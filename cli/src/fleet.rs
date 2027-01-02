//! Fleet mode: one debugger, many live instances.
//!
//! Patches roll out in stages over a deterministic instance order (stable hash
//! of the instance name), with a hold and health guard between stages and
//! automatic rollback. Combined with a request `cohort`, this gives two
//! independent canary dimensions: *which instances* and *which users*.
//! There is no claim of atomic fleet-wide activation; every instance reports
//! its own outcome.

use crate::client::Client;
use atto_debug_proto::cohort::stable_hash;
use atto_debug_proto::{Event, PatchSpec, PatchState, Reply, Request};
use std::collections::HashMap;
use std::time::Duration;

/// Lease renewal period; the agent lease is 120s.
pub const HEARTBEAT: Duration = Duration::from_secs(30);

pub struct Member {
    pub target: String,
    pub client: Result<Client, String>,
}

impl Member {
    pub fn instance(&self) -> &str {
        match &self.client { Ok(c) if !c.build.instance.is_empty() => &c.build.instance, _ => &self.target }
    }
}

pub struct Fleet { pub members: Vec<Member> }

#[derive(Clone, Debug)]
pub struct Rollout {
    /// Cumulative percentage of instances per stage, e.g. `[1, 25, 100]`.
    pub stages: Vec<u32>,
    pub hold: Duration,
    /// Abort if any patched instance drops more than this many extra events during a hold.
    pub max_dropped: u64,
}

impl Default for Rollout {
    fn default() -> Self { Self { stages: vec![100], hold: Duration::ZERO, max_dropped: 1000 } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome { Applied { stage: usize, sites: usize }, NotSelected, Failed(String), RolledBack, Unreachable(String) }

#[derive(Debug)]
pub struct RolloutReport {
    pub patch_id: String,
    pub outcomes: Vec<(String, Outcome)>,
    pub rolled_back: bool,
    pub reason: Option<String>,
}

impl Fleet {
    pub fn connect(targets: &[String], token: Option<&str>) -> Self { Self::open(targets, |t| Client::connect(t, token)) }

    /// Watch targets that another debugger may control.
    pub fn observe(targets: &[String], token: Option<&str>) -> Self { Self::open(targets, |t| Client::observe(t, token)) }

    fn open(targets: &[String], connect: impl Fn(&str) -> Result<Client, String> + Sync) -> Self {
        let connect = &connect;
        let members = std::thread::scope(|s| {
            let hs: Vec<_> = targets.iter().map(|t| s.spawn(move || Member { target: t.clone(), client: connect(t) })).collect();
            hs.into_iter().map(|h| h.join().expect("connect thread")).collect()
        });
        Self { members }
    }

    pub fn from_clients(clients: Vec<Client>) -> Self {
        Self { members: clients.into_iter().map(|c| Member { target: c.target.clone(), client: Ok(c) }).collect() }
    }

    /// Run the same request on every reachable member, in parallel.
    pub fn broadcast(&mut self, req: &Request) -> Vec<(String, Result<Reply, String>)> {
        self.on(&(0..self.members.len()).collect::<Vec<_>>(), req)
    }

    fn on(&mut self, idx: &[usize], req: &Request) -> Vec<(String, Result<Reply, String>)> {
        std::thread::scope(|s| {
            let hs: Vec<_> = self.members.iter_mut().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, m)| {
                let req = req.clone();
                s.spawn(move || {
                    let name = m.instance().to_string();
                    let r = match &mut m.client { Ok(c) => c.ok(req), Err(e) => Err(format!("unreachable: {e}")) };
                    (name, r)
                })
            }).collect();
            hs.into_iter().map(|h| h.join().expect("fleet thread")).collect()
        })
    }

    /// Ask one instance, by name. The name may be left out while only one is attached.
    pub fn one(&mut self, instance: Option<&str>, req: Request) -> Result<(String, Reply), String> {
        let found: Vec<usize> = (0..self.members.len()).filter(|i| instance.is_none_or(|n| n == self.members[*i].instance())).collect();
        match (found.as_slice(), instance) {
            ([i], _) => { let (name, r) = self.on(&[*i], &req).remove(0); Ok((name, r?)) }
            ([], Some(n)) => Err(format!("no attached instance is named `{n}`")),
            ([], None) => Err("no instance attached".into()),
            _ => Err(format!("name one instance: {}", self.members.iter().map(Member::instance).collect::<Vec<_>>().join(", "))),
        }
    }

    pub fn mixed_builds(&self) -> bool {
        let mut it = self.members.iter().filter_map(|m| m.client.as_ref().ok()).map(|c| &c.build.static_manifest_sha256);
        let first = it.next();
        it.any(|x| Some(x) != first)
    }

    /// Deterministic canary order: same instances first on every run.
    pub fn canary_order(&self, salt: u64) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.members.len()).collect();
        idx.sort_by_key(|i| (stable_hash(self.members[*i].instance().as_bytes(), salt), *i));
        idx
    }

    pub fn rollout(&mut self, mut patch: PatchSpec, plan: &Rollout, log: &mut dyn FnMut(String)) -> Result<RolloutReport, String> {
        if patch.sites.iter().any(|s| !s.is_build_portable()) && self.mixed_builds() {
            return Err("ordinal (#N) selectors are build-specific and this fleet runs mixed builds; select by id:, fn:, kind: or file:".into());
        }
        if plan.stages.is_empty() || plan.stages.iter().any(|p| *p == 0 || *p > 100) || plan.stages.windows(2).any(|w| w[0] >= w[1]) {
            return Err("stages must be strictly increasing percentages in 1..=100".into());
        }
        // One id and one cohort salt fleet-wide: a user is in or out on every instance.
        let id = patch.id.clone().unwrap_or_else(|| format!("f{:x}", stable_hash(format!("{patch:?}{:?}", std::time::SystemTime::now()).as_bytes(), 0) & 0xffff_ffff));
        patch.id = Some(id.clone());
        if patch.salt == 0 { patch.salt = stable_hash(id.as_bytes(), 0x5eed); }
        patch.validate()?;

        let mut outcomes: HashMap<usize, Outcome> = HashMap::new();
        for (i, m) in self.members.iter().enumerate() {
            if let Err(e) = &m.client { outcomes.insert(i, Outcome::Unreachable(e.clone())); }
        }
        let order: Vec<usize> = self.canary_order(patch.salt).into_iter().filter(|i| !outcomes.contains_key(i)).collect();
        if order.is_empty() { return Err("no reachable instances".into()); }
        let mut applied: Vec<usize> = Vec::new();
        let mut failure: Option<String> = None;

        for (stage, pct) in plan.stages.iter().enumerate() {
            // Round down (min 1): a canary stage never touches more instances than asked.
            let want = ((order.len() as u64 * *pct as u64 / 100) as usize).clamp(1, order.len());
            let batch: Vec<usize> = order[applied.len()..want].to_vec();
            if batch.is_empty() { continue; }
            let baseline = self.dropped(&batch);
            for (i, (name, r)) in batch.iter().zip(self.on(&batch, &Request::Apply { patch: patch.clone() })) {
                match r {
                    Ok(Reply::Applied { sites, .. }) => { applied.push(*i); outcomes.insert(*i, Outcome::Applied { stage: stage + 1, sites: sites.len() }); }
                    Ok(other) => { failure.get_or_insert(format!("{name}: unexpected {other:?}")); outcomes.insert(*i, Outcome::Failed(format!("{other:?}"))); }
                    Err(e) => { failure.get_or_insert(format!("{name}: {e}")); outcomes.insert(*i, Outcome::Failed(e)); }
                }
            }
            log(format!("stage {} ({pct}%): {} instance(s) patched", stage + 1, applied.len()));
            if failure.is_some() { break; }
            if !plan.hold.is_zero() && stage + 1 < plan.stages.len() {
                std::thread::sleep(plan.hold);
                if let Some(f) = self.guard(&batch, &baseline, &id, plan) { failure = Some(f); break; }
                log(format!("stage {} healthy after {:?}", stage + 1, plan.hold));
            }
        }
        for i in order.iter() { outcomes.entry(*i).or_insert(Outcome::NotSelected); }
        let rolled_back = failure.is_some();
        if rolled_back {
            log(format!("rolling back patch {id}: {}", failure.as_deref().unwrap_or("")));
            let _ = self.on(&applied, &Request::Remove { patch_id: Some(id.clone()) });
            for i in &applied { outcomes.insert(*i, Outcome::RolledBack); }
        }
        let mut out: Vec<(String, Outcome)> = outcomes.into_iter().map(|(i, o)| (self.members[i].instance().to_string(), o)).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(RolloutReport { patch_id: id, outcomes: out, rolled_back, reason: failure })
    }

    fn dropped(&mut self, idx: &[usize]) -> Vec<u64> {
        self.on(idx, &Request::Info).into_iter().map(|(_, r)| match r { Ok(Reply::Info { events_dropped, .. }) => events_dropped, _ => 0 }).collect()
    }

    fn guard(&mut self, batch: &[usize], baseline: &[u64], id: &str, plan: &Rollout) -> Option<String> {
        for ((name, r), base) in self.on(batch, &Request::Info).into_iter().zip(baseline) {
            match r {
                Ok(Reply::Info { events_dropped, .. }) if events_dropped.saturating_sub(*base) > plan.max_dropped =>
                    return Some(format!("{name}: dropped {} events during hold (limit {})", events_dropped - base, plan.max_dropped)),
                Ok(_) => {}
                Err(e) => return Some(format!("{name}: {e}")),
            }
        }
        for (name, r) in self.on(batch, &Request::Patches) {
            if let Ok(Reply::Patches { patches }) = r {
                match patches.iter().find(|p| p.id == id) {
                    Some(p) if p.state == PatchState::Active || p.state == PatchState::Exhausted => {}
                    Some(p) => return Some(format!("{name}: patch is {:?}", p.state)),
                    None => return Some(format!("{name}: patch disappeared")),
                }
            }
        }
        None
    }

    /// Feed lines from `input` to `f`, renewing every member's lease while
    /// idle so an operator thinking (or an agent between tool calls) does not
    /// trip the dead-man switch. Stops when `f` returns false or input ends.
    pub fn lines_with_heartbeat<R: std::io::BufRead + Send + 'static>(&mut self, input: R, mut f: impl FnMut(&mut Fleet, String) -> bool) {
        // Bound both the in-flight line and queued input while fleet calls run.
        let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
        std::thread::spawn(move || {
            use std::io::{BufRead, Read};
            let mut input = input;
            loop {
                let mut line = String::new();
                let Ok(size) = (&mut input).take(65537).read_line(&mut line) else { break };
                if size == 0 { break; }
                if size > 65536 {
                    eprintln!("a line is longer than 64 KiB; input ends here");
                    break;
                }
                // The last line may end without a newline.
                if line.ends_with('\n') { line.pop(); }
                if line.ends_with('\r') { line.pop(); }
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut last = std::time::Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(line) => { if !f(self, line) { return; } }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
            if last.elapsed() >= HEARTBEAT { self.broadcast(&Request::Ping); last = std::time::Instant::now(); }
        }
    }

    /// Long-poll every member and merge new events, tagged by instance.
    pub fn poll(&mut self, cursors: &mut HashMap<String, u64>, wait_ms: u64) -> Vec<(String, Event)> {
        let reqs: Vec<(usize, Request)> = self.members.iter().enumerate().map(|(i, m)| {
            (i, Request::Poll { after_seq: *cursors.get(m.instance()).unwrap_or(&0), max: 500, wait_ms })
        }).collect();
        let results: Vec<(String, Result<Reply, String>)> = std::thread::scope(|s| {
            let hs: Vec<_> = self.members.iter_mut().zip(reqs).map(|(m, (_, req))| s.spawn(move || {
                let name = m.instance().to_string();
                let r = match &mut m.client { Ok(c) => c.ok(req), Err(e) => Err(e.clone()) };
                (name, r)
            })).collect();
            hs.into_iter().map(|h| h.join().expect("poll thread")).collect()
        });
        let mut out = Vec::new();
        for (name, r) in results {
            if let Ok(Reply::Events { events, next_seq, .. }) = r {
                cursors.insert(name.clone(), next_seq);
                out.extend(events.into_iter().map(|e| (name.clone(), e)));
            }
        }
        out.sort_by_key(|(_, e)| e.unix_ms);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atto_debug_agent::{transport, Agent, AgentConfig};
    use atto_debug_proto::{Action, BuildIdentity, Cohort, FieldDecl, FieldTy, RequestCtx, SiteDecl, SiteKind, SiteSelector, Value};
    use std::sync::Arc;

    fn instance(name: &str, manifest: &str, with_attempt: bool) -> (Arc<Agent>, String) {
        let mut fields = vec![FieldDecl { name: "msg".into(), ty: FieldTy::Str }];
        if with_attempt { fields.push(FieldDecl { name: "attempt".into(), ty: FieldTy::Int }); }
        let sites = vec![SiteDecl { ordinal: 0, semantic_id: "svc::call".into(), kind: SiteKind::FnEntry, symbol: "Svc.call".into(), file: "s.atto".into(), line: 1, fields }];
        let a = Agent::new(AgentConfig::new(BuildIdentity { instance: name.into(), static_manifest_sha256: manifest.into(), boot_id: name.into(), ..Default::default() }, sites));
        let ep = transport::serve(&a, &transport::Endpoint::Tcp("127.0.0.1:0".into())).unwrap().endpoint;
        (a, ep)
    }

    #[test]
    fn staged_rollout_with_shared_cohort_salt() {
        let insts: Vec<_> = (0..5).map(|i| instance(&format!("i{i}"), "m1", true)).collect();
        let mut f = Fleet::connect(&insts.iter().map(|(_, e)| e.clone()).collect::<Vec<_>>(), None);
        let mut p = PatchSpec::new(vec![SiteSelector::SemanticId("svc::*".into())], Action::Trace);
        p.cohort = Cohort::Percent { basis_points: 3000 };
        let plan = Rollout { stages: vec![20, 60, 100], hold: Duration::from_millis(50), max_dropped: 10 };
        let mut log = Vec::new();
        let r = f.rollout(p, &plan, &mut |l| log.push(l)).unwrap();
        assert!(!r.rolled_back, "{:?}", r.reason);
        let stages: Vec<usize> = r.outcomes.iter().map(|(_, o)| match o { Outcome::Applied { stage, .. } => *stage, o => panic!("{o:?}") }).collect();
        assert_eq!((stages.iter().filter(|s| **s == 1).count(), stages.iter().filter(|s| **s == 2).count(), stages.iter().filter(|s| **s == 3).count()), (1, 2, 2));
        // Same user gets the same decision on every instance (shared salt).
        for u in 0..200 {
            let ctx = RequestCtx { user: Some(format!("u{u}")), ..Default::default() };
            for (a, _) in &insts { a.fire(0, &ctx, &[Value::Str("m"), Value::Int(1)]); }
        }
        let mut per_instance_users: Vec<Vec<String>> = Vec::new();
        for (_, r) in f.broadcast(&Request::Poll { after_seq: 0, max: 1000, wait_ms: 0 }) {
            let Ok(Reply::Events { events, .. }) = r else { panic!() };
            let mut users: Vec<String> = events.iter().map(|e| e.ctx["user"].as_str().unwrap().to_string()).collect();
            users.sort();
            per_instance_users.push(users);
        }
        assert!(per_instance_users.windows(2).all(|w| w[0] == w[1]));
        let n = per_instance_users[0].len();
        assert!((35..85).contains(&n), "30% cohort of 200 users selected {n}");
        assert_eq!(f.canary_order(7), f.canary_order(7));
    }

    #[test]
    fn failure_mid_rollout_rolls_back_every_patched_instance() {
        // i-bad's build lacks `attempt`, so the predicate fails verification there.
        let good: Vec<_> = (0..3).map(|i| instance(&format!("good{i}"), "m1", true)).collect();
        let bad = instance("bad", "m2", false);
        let mut targets: Vec<String> = good.iter().map(|(_, e)| e.clone()).collect();
        targets.push(bad.1.clone());
        let mut f = Fleet::connect(&targets, None);
        assert!(f.mixed_builds());
        let mut p = PatchSpec::new(vec![SiteSelector::Symbol("Svc.call".into())], Action::Count);
        p.when = Some("attempt > 2".into());
        let r = f.rollout(p.clone(), &Rollout { stages: vec![25, 50, 75, 100], ..Default::default() }, &mut |_| {}).unwrap();
        assert!(r.rolled_back);
        assert!(r.reason.as_deref().unwrap().contains("attempt"));
        assert!(r.outcomes.iter().any(|(n, o)| n == "bad" && matches!(o, Outcome::Failed(_))));
        assert!(r.outcomes.iter().all(|(_, o)| !matches!(o, Outcome::Applied { .. })));
        for (a, _) in good.iter().chain([&bad]) { assert!(!a.armed(0), "patch left armed after rollback"); }
        // Ordinal selectors are refused outright on a mixed-build fleet.
        p.sites = vec![SiteSelector::Ordinal(0)];
        assert!(f.rollout(p, &Rollout::default(), &mut |_| {}).unwrap_err().contains("mixed builds"));
    }

    #[test]
    fn unreachable_instances_are_reported_not_hidden() {
        let (_a, ep) = instance("up", "m1", true);
        let mut f = Fleet::connect(&[ep, "tcp:127.0.0.1:1".into()], None);
        let r = f.rollout(PatchSpec::new(vec![SiteSelector::Ordinal(0)], Action::Count), &Rollout::default(), &mut |_| {}).unwrap();
        assert!(r.outcomes.iter().any(|(_, o)| matches!(o, Outcome::Unreachable(_))));
        assert!(r.outcomes.iter().any(|(n, o)| n == "up" && matches!(o, Outcome::Applied { .. })));
    }
}
