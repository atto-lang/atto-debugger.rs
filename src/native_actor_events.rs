//! Reads `atto-actor-events-v5` (and v4, which did not say what waited, v3, which did not say what was caught, v2, which
//! did not say why something failed, and v1, which had no statements): what the general actors of a native program did.
//! The shared runtime of atto-source.llvm and atto-source.cranelift writes it
//! (its docs/ACTOR_EVENTS_V1.md). A file that breaks a promise of that format is
//! refused as a whole. What a full buffer dropped is unknown here, never zero.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use sha2::{Digest, Sha256};
use std::io::{BufRead, Read};

const VERSIONS: [&str; 5] = ["atto-actor-events-v1", "atto-actor-events-v2", "atto-actor-events-v3", "atto-actor-events-v4", "atto-actor-events-v5"];
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorEventKind { Spawn, Send, Receive, PanicNotice, Restart, Stop, Cancel, MailboxPressure, Catch, Suspend, Resume }
use ActorEventKind::*;

pub(crate) const KINDS: [(&str, ActorEventKind); 11] = [("spawn", Spawn), ("send", Send), ("receive", Receive),
    ("panic_notice", PanicNotice), ("restart", Restart), ("stop", Stop), ("cancel", Cancel),
    ("mailbox_pressure", MailboxPressure), ("catch", Catch),
    ("suspend", Suspend), ("resume", Resume)];

/// Why a turn or a hook failed, or would have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureReason { Throw, Raise, Panic, Overflow, DivisionByZero, ShiftCount, OutOfBounds, Other }

/// As the file names a reason, and as it is shown.
const REASONS: [(&str, FailureReason, &str); 8] = [
    ("throw", FailureReason::Throw, "throw!"), ("raise", FailureReason::Raise, "raise!"),
    ("panic", FailureReason::Panic, "panic!"), ("overflow", FailureReason::Overflow, "integer overflow"),
    ("division_by_zero", FailureReason::DivisionByZero, "division by zero"),
    ("shift_count", FailureReason::ShiftCount, "shift count out of range"),
    ("out_of_bounds", FailureReason::OutOfBounds, "index out of bounds"), ("other", FailureReason::Other, "unclassified")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorEvent {
    /// Counts all events of the program; a cause has a lower number than its effect.
    pub sequence: u64,
    pub actor: u64,
    pub incarnation: u64,
    pub image: u64,
    pub kind: ActorEventKind,
    /// The spawned actor or the receiver.
    pub peer: Option<u64>,
    /// The number of the message in the receiver's mailbox. Of a `Suspend` or a `Resume`:
    /// the message of the receive that waits, or none for a hook and for `main`.
    pub mail: Option<u64>,
    /// The statement that spawned, sent, failed, caught or waits, as a row of the image's list.
    pub site: Option<u64>,
    /// Of a `PanicNotice` or a `Catch`, if the program was compiled for debugging.
    pub reason: Option<FailureReason>,
    /// Of a `Catch`: the statement where the failure began.
    pub origin: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorState {
    /// Actor 0: `main` and everything else that is no general actor.
    Main,
    NeverSpawned,
    Running,
    Stopped,
    /// It stopped right after a failure.
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedActor {
    pub name: String,
    pub dropped: u64,
    pub state: ActorState,
    pub incarnation: u64,
    /// The creator, unless its `spawn` was dropped.
    pub spawned_by: Option<u64>,
    /// The next four count kept events only.
    pub sent: u64,
    pub received: u64,
    pub refused: u64,
    pub failures: u64,
    /// Messages in the mailbox that no turn took. Unknown if any event was dropped.
    pub unreceived: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorEvents {
    pub actors: BTreeMap<u64, RecordedActor>,
    pub events: Vec<ActorEvent>,
    /// The code that ran. Version 1 does not say.
    pub images: BTreeMap<u64, CodeImage>,
    received: BTreeSet<(u64, u64)>,
    /// The sequence numbers of the `suspend` events that no `resume` followed.
    waiting: BTreeSet<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeImage {
    /// The digest of the program's file, or of the file of a later version.
    pub sha256: String,
    /// The digest that names its list of statements, if it has one.
    pub sites: Option<String>,
}

/// The statements of a program, from the map that the compiler wrote with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorSites {
    pub(crate) id: String,
    /// The digests of the source and of the object that the compiler wrote.
    pub(crate) source: String,
    pub(crate) object: Option<String>,
    /// The key of each row.
    pub(crate) keys: Vec<String>,
    /// `file:line:column` of each row.
    places: Vec<String>,
}

impl ActorSites {
    /// Reads the `MAP.json` of `emit-debug-nominal-object-v1`.
    pub fn read(map: &[u8]) -> Result<Self, String> {
        let map: serde_json::Value = serde_json::from_slice(map).map_err(|e| e.to_string())?;
        let source = map["build"]["source_tree"].as_str().and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| hexadecimal(s)).ok_or("no source digest")?;
        let mut list = format!("atto-actor-sites-v1\n{source}\n");
        let (mut keys, mut places) = (Vec::new(), Vec::new());
        for site in map["sites"].as_array().ok_or("no sites")? {
            let text = |name: &str| site[name].as_str().filter(|s| !s.chars().any(char::is_control));
            let (Some(key), Some(file), Some(line), Some(column)) =
                (text("semantic_id"), text("file"), site["line"].as_u64(), site["column"].as_u64()) else {
                return Err("a site has no key or position".into());
            };
            let _ = writeln!(list, "{key}\t{line}\t{column}");
            keys.push(key.to_string());
            places.push(format!("{file}:{line}:{column}"));
        }
        let object = map["build"]["artifact_sha256"].as_str().filter(|s| hexadecimal(s)).map(String::from);
        Ok(Self { id: sha256(list.as_bytes()), source: source.into(), object, keys, places })
    }
}

pub(crate) fn sha256(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }
pub(crate) fn hexadecimal(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn decimal(s: &str) -> Result<u64, String> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("`{}` is no number", s.escape_debug()));
    }
    s.parse().map_err(|_| format!("{s} is too large"))
}
fn optional(s: &str) -> Result<Option<u64>, String> {
    if s == "-" { Ok(None) } else { decimal(s).map(Some) }
}

/// Reads a whole file, or says in which line it is wrong.
pub fn read_actor_events(reader: impl BufRead) -> Result<ActorEvents, String> {
    let mut text = String::new();
    reader.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_BYTES { return Err(format!("more than {MAX_BYTES} bytes")); }
    let body = text.strip_suffix('\n').ok_or("the file is not complete")?;
    let mut lines = body.split('\n').enumerate().map(|(n, line)| (n + 1, line));
    let version = lines.next().and_then(|(_, line)| VERSIONS.iter().position(|v| *v == line));
    let version = version.ok_or("line 1 is not `atto-actor-events-v5`")?;
    let mut reading = Reading { sited: version > 0, reasoned: version > 1, caught: version > 2, waits: version > 3, ..Reading::default() };
    for (number, line) in lines {
        reading.line(line).map_err(|e| format!("line {number}: {e}"))?;
    }
    reading.finish()
}

#[derive(Default)]
struct Reading {
    /// Since version 2: images have lists and events have statements.
    sited: bool,
    /// Since version 3: a failure has a reason and a statement.
    reasoned: bool,
    /// Since version 4: the program says what it caught.
    caught: bool,
    /// Since version 5: receives, hooks and main say that they wait.
    waits: bool,
    images: BTreeMap<u64, CodeImage>,
    actors: BTreeMap<u64, RecordedActor>,
    /// Events that the `actor` lines announce and that have not come yet.
    missing: BTreeMap<u64, u64>,
    events: Vec<ActorEvent>,
    /// The last event of each actor.
    last: BTreeMap<u64, ActorEventKind>,
    sent: BTreeSet<(u64, u64)>,
    received: BTreeSet<(u64, u64)>,
    /// The `suspend` of each wait that is not over, by actor and message.
    waiting: BTreeMap<(u64, Option<u64>), u64>,
    /// The `suspend` of each wait that was given up.
    abandoned: BTreeSet<u64>,
    dropped: u64,
    ended: bool,
}

impl Reading {
    fn line(&mut self, line: &str) -> Result<(), String> {
        if self.ended { return Err("nothing may follow `end`".into()); }
        let fields: Vec<_> = line.split('\t').collect();
        match fields.as_slice() {
            ["actor", id, name, kept, dropped] => self.actor(decimal(id)?, name, decimal(kept)?, decimal(dropped)?),
            ["image", id, sha256, sites] if self.sited => self.image(decimal(id)?, sha256, sites),
            ["event", sequence, actor, incarnation, image, kind, peer, mail, more @ ..]
                if more.len() == usize::from(self.sited) + usize::from(self.reasoned) + usize::from(self.caught) => {
                let kind = KINDS.iter().find(|(name, _)| name == kind).ok_or("unknown kind of event")?.1;
                let reason = match more.get(1) {
                    None | Some(&"-") => None,
                    Some(reason) => Some(REASONS.iter().find(|(name, ..)| name == reason).ok_or("unknown reason of a failure")?.1),
                };
                self.event(ActorEvent { sequence: decimal(sequence)?, actor: decimal(actor)?,
                    incarnation: decimal(incarnation)?, image: decimal(image)?, kind, peer: optional(peer)?, mail: optional(mail)?,
                    site: more.first().map_or(Ok(None), |site| optional(site))?, reason,
                    origin: more.get(2).map_or(Ok(None), |origin| optional(origin))? })
            }
            ["end", count] => {
                self.ended = true;
                if decimal(count)? == self.events.len() as u64 { Ok(()) } else { Err("another number of events".into()) }
            }
            _ => Err("expected an actor, an event or the end".into()),
        }
    }

    fn image(&mut self, id: u64, sha256: &str, sites: &str) -> Result<(), String> {
        if !self.actors.is_empty() || !hexadecimal(sha256) || !(sites == "-" || hexadecimal(sites)) { return Err("not a code image".into()); }
        let sites = (sites != "-").then(|| sites.into());
        if self.images.insert(id, CodeImage { sha256: sha256.into(), sites }).is_some() { return Err(format!("image {id} is listed twice")); }
        Ok(())
    }

    fn actor(&mut self, id: u64, name: &str, kept: u64, dropped: u64) -> Result<(), String> {
        if !self.events.is_empty() { return Err("an actor after the first event".into()); }
        if name.is_empty() || name.chars().any(char::is_control) { return Err("no name for an actor".into()); }
        if dropped > 0 && kept == 0 { return Err("a buffer keeps its newest events".into()); }
        self.dropped = self.dropped.checked_add(dropped).ok_or("too many events")?;
        let state = if id == 0 { ActorState::Main } else if kept == 0 { ActorState::NeverSpawned } else { ActorState::Running };
        let actor = RecordedActor { name: name.into(), dropped, state, incarnation: 1, spawned_by: None,
            sent: 0, received: 0, refused: 0, failures: 0, unreceived: None };
        if self.actors.insert(id, actor).is_some() { return Err(format!("actor {id} is listed twice")); }
        self.missing.insert(id, kept);
        Ok(())
    }

    fn event(&mut self, event: ActorEvent) -> Result<(), String> {
        let ActorEvent { sequence, actor: id, incarnation, image, kind, peer, mail, site, reason, origin } = event;
        // Without drops the numbers have no gaps; with them, no more than were dropped.
        let kept = self.events.len() as u64;
        if self.events.last().is_some_and(|last| last.sequence >= sequence) || sequence - kept.min(sequence) > self.dropped {
            return Err("the sequence is wrong".into());
        }
        let left = self.missing.get_mut(&id).ok_or("the actor is not listed")?;
        *left = left.checked_sub(1).ok_or("more events than the actor kept")?;
        let waits = matches!(kind, Suspend | Resume);
        if peer.is_some() != matches!(kind, Spawn | Send | MailboxPressure) || (mail.is_some() != matches!(kind, Send | Receive) && !waits) {
            return Err("the event has the wrong fields".into());
        }
        let code = self.images.get(&image);
        if self.sited && code.is_none() { return Err("the code image is not listed".into()); }
        if (kind == Catch && !self.caught) || (waits && !self.waits) { return Err("this version has no such event".into()); }
        let failed = self.reasoned && kind == PanicNotice;
        let caught = kind == Catch;
        if site.is_some() && (!(peer.is_some() || failed || caught || waits) || code.is_none_or(|code| code.sites.is_none())) {
            return Err("the event cannot have a statement".into());
        }
        if caught && site.is_none() { return Err("only a statement can catch".into()); }
        let began = if caught { origin.is_some() } else { failed && site.is_some() };
        if reason.is_some() != began || (origin.is_some() && !caught) {
            return Err("a failure has both a statement and a reason, or none".into());
        }
        // main spawns, sends, fails, catches and waits. Everything else only happens to an actor.
        if id == 0 && peer.is_none() && !matches!(kind, PanicNotice | Catch | Suspend | Resume) { return Err("main is no actor".into()); }
        if id == 0 && waits && mail.is_some() { return Err("main has no messages".into()); }
        // The cleanup of an actor that failed can catch something or wait before it restarts or stops.
        let before = if caught || waits { self.last.get(&id).copied() } else { self.last.insert(id, kind) };
        if id == 0 && before == Some(PanicNotice) { return Err("main had failed".into()); }
        if matches!(before, Some(Stop | Cancel)) { return Err("the actor had ended".into()); }
        let (complete, known) = (self.dropped == 0, self.actors[&id].dropped == 0 || before.is_some());
        let actor = self.actors.get_mut(&id).ok_or("the actor is not listed")?;
        let expected = actor.incarnation + u64::from(kind == Restart);
        if incarnation == 0 || (known && incarnation != expected) { return Err("the incarnation is wrong".into()); }
        actor.incarnation = incarnation;
        if id != 0 && complete && actor.spawned_by.is_none() { return Err("the actor was not spawned yet".into()); }
        match kind {
            Spawn | Catch => {}
            Suspend | Resume => {
                let own = self.actors[&id].dropped == 0;
                if own && mail.is_some_and(|mail| !self.received.contains(&(id, mail))) { return Err("a message waits before it was received".into()); }
                if kind == Resume {
                    if self.waiting.remove(&(id, mail)).is_none() && own { return Err("nothing waited".into()); }
                } else if let Some(before) = self.waiting.insert((id, mail), sequence) {
                    // Only a hook can be given up and then run again, when an upgrade is undone.
                    if id == 0 || mail.is_some() { return Err("it waits already".into()); }
                    self.abandoned.insert(before);
                }
            }
            Send => actor.sent += 1,
            Receive => actor.received += 1,
            MailboxPressure => actor.refused += 1,
            PanicNotice => actor.failures += 1,
            Restart if known && before != Some(PanicNotice) => return Err("a restart without a failure".into()),
            Restart => {
                self.abandoned.extend(self.waiting.iter().filter(|((actor, _), _)| *actor == id).map(|(_, suspend)| *suspend));
                self.waiting.retain(|(actor, _), _| *actor != id);
            }
            Stop => actor.state = if before == Some(PanicNotice) { ActorState::Failed } else { ActorState::Stopped },
            Cancel => actor.state = ActorState::Cancelled,
        }
        if let Some(peer) = peer {
            let other = self.actors.get_mut(&peer).filter(|_| peer != 0).ok_or("the other actor is not listed")?;
            // A message may be waiting in a reserved slot before its actor is spawned.
            if kind == Spawn && (peer == id || other.spawned_by.replace(id).is_some()) {
                return Err("an actor is spawned once".into());
            }
        }
        match (kind, mail) {
            (Send, Some(mail)) if self.received.contains(&(peer.unwrap_or(0), mail)) || !self.sent.insert((peer.unwrap_or(0), mail)) =>
                return Err("the message was sent before".into()),
            (Receive, Some(mail)) if !self.received.insert((id, mail)) => return Err("the message was received before".into()),
            (Receive, Some(mail)) if complete && !self.sent.contains(&(id, mail)) => return Err("the message was not sent yet".into()),
            _ => {}
        }
        self.events.push(event);
        Ok(())
    }

    fn finish(mut self) -> Result<ActorEvents, String> {
        if !self.ended { return Err("the file is not complete".into()); }
        if !self.actors.contains_key(&0) { return Err("main is not listed".into()); }
        if self.missing.values().any(|left| *left > 0) { return Err("an actor kept more events than the file has".into()); }
        if self.dropped == 0 {
            let waiting = self.sent.difference(&self.received).fold(BTreeMap::new(), |mut all, (actor, _)| { *all.entry(*actor).or_insert(0) += 1; all });
            for (id, actor) in &mut self.actors { actor.unreceived = Some(waiting.get(id).copied().unwrap_or(0)); }
        }
        Ok(ActorEvents { actors: self.actors, events: self.events, images: self.images, received: self.received, waiting: self.abandoned.into_iter().chain(self.waiting.into_values()).collect() })
    }
}

impl ActorEvents {
    fn label(&self, id: u64) -> String {
        match (id, self.actors.get(&id)) {
            (0, _) | (_, None) => "main".into(),
            (_, Some(actor)) => format!("{}#{id}", actor.name),
        }
    }

    /// One line for each actor. `7+` means at least 7 and `?` unknown, because events were dropped.
    pub fn table(&self) -> String {
        let dropped: u64 = self.actors.values().map(|a| a.dropped).sum();
        let mut out = format!("actors={} events={} dropped={dropped} complete={}\n", self.actors.len() - 1, self.events.len(), dropped == 0);
        out += "actor\tstate\tspawned_by\tincarnation\tsent\treceived\tunreceived\trefused\tfailures\tdropped\n";
        for (id, a) in &self.actors {
            let state = match a.state {
                ActorState::Main => "-", ActorState::NeverSpawned => "never_spawned", ActorState::Running => "running",
                ActorState::Stopped => "stopped", ActorState::Failed => "failed", ActorState::Cancelled => "cancelled",
            };
            let by = match a.spawned_by {
                Some(by) => self.label(by),
                None if *id == 0 || a.state == ActorState::NeverSpawned => "-".into(),
                None => "?".into(),
            };
            let more = if a.dropped > 0 { "+" } else { "" };
            let waiting = match a.unreceived { _ if *id == 0 => "-".into(), Some(n) => n.to_string(), None => "?".into() };
            let _ = writeln!(out, "{}\t{state}\t{by}\t{}\t{}{more}\t{}{more}\t{waiting}\t{}{more}\t{}{more}\t{}",
                self.label(*id), a.incarnation, a.sent, a.received, a.refused, a.failures, a.dropped);
        }
        out
    }

    /// The events in order. With `only`, what this actor did and what others did to it.
    /// With `sites`, where the program spawned, sent, failed, caught and waited.
    pub fn timeline(&self, only: Option<u64>, sites: &[ActorSites]) -> Result<String, String> {
        if sites.iter().any(|list| !self.images.values().any(|image| image.sites.as_ref() == Some(&list.id))) {
            return Err("a map belongs to another program than this recording".into());
        }
        if let Some(id) = only.filter(|id| !self.actors.contains_key(id)) { return Err(format!("no actor {id}")); }
        let mut out = String::new();
        for (id, a) in &self.actors {
            if a.dropped > 0 && only.is_none_or(|only| only == *id) {
                let _ = writeln!(out, "-\t{}\tdropped its first {} events", self.label(*id), a.dropped);
            }
        }
        for e in self.events.iter().filter(|e| only.is_none_or(|id| e.actor == id || e.peer == Some(id))) {
            let (peer, mail) = (e.peer.map(|id| self.label(id)).unwrap_or_default(), e.mail.unwrap_or(0));
            let list = self.images.get(&e.image).and_then(|image| sites.iter().find(|list| Some(&list.id) == image.sites.as_ref()));
            let place = |row: Option<u64>| match (list, row) {
                (Some(list), Some(row)) => usize::try_from(row).ok().and_then(|row| list.places.get(row)).map(Some)
                    .ok_or("an event has a statement that the map does not have"),
                _ => Ok(None),
            };
            let why = REASONS.iter().find(|(_, reason, _)| Some(*reason) == e.reason).map(|(_, _, why)| *why);
            let receive = |mail: Option<u64>| mail.map_or_else(String::new, |mail| format!(" in receive {mail}"));
            let what = match e.kind {
                Spawn => format!("spawn {peer}"),
                Send => {
                    // The receiver's own buffer knows, if it still has everything.
                    let lost = e.peer.is_some_and(|id| self.actors[&id].dropped == 0 && !self.received.contains(&(id, mail)));
                    format!("send {mail} to {peer}{}", if lost { ", never received" } else { "" })
                }
                Receive => format!("receive {mail}"),
                MailboxPressure => format!("refused by the full mailbox of {peer}"),
                PanicNotice => match (why, e.reason) {
                    (Some(why), Some(FailureReason::Throw | FailureReason::Raise)) => format!("failed: uncaught {why}"),
                    (Some(why), _) => format!("failed: {why}"),
                    (None, _) => "failed".into(),
                },
                Catch => match (why, place(e.origin)?) {
                    (Some(why), Some(began)) => format!("caught: {why} from {began}"),
                    (Some(why), None) => format!("caught: {why}"),
                    (None, _) => "caught".into(),
                },
                // Its own buffer keeps what is newer, so a missing `resume` never came.
                Suspend => format!("waits{}{}", receive(e.mail), if self.waiting.contains(&e.sequence) { ", never went on" } else { "" }),
                Resume => format!("goes on{}", receive(e.mail)),
                Restart => format!("restart as incarnation {}", e.incarnation),
                Stop => "stop".into(),
                Cancel => "cancelled".into(),
            };
            let image = if e.image == 1 { String::new() } else { format!(" (image {})", e.image) };
            let place = place(e.site)?.map_or_else(String::new, |place| format!("\t{place}"));
            let _ = writeln!(out, "{}\t{}\t{what}{image}{place}", e.sequence, self.label(e.actor));
        }
        Ok(out)
    }
}
