//! Optional host-only SQLite persistence. Local application-owned database only.
use crate::event_v1::{parse_capture, id};
use crate::{BuildIdentity, EventSummary};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::{io::BufRead, path::Path};

const SCHEMA: &str = include_str!("schema.sql");
const LEDGER_SCHEMA: &str = include_str!("retention_ledger.sql");
const MAX_QUERY: usize = 1000;
const MAX_PRUNE: usize = 10_000;
const MAX_STORED_EVENTS: usize = 100_000;
const COUNT_BUILDS: &str = "SELECT count(*) FROM (SELECT 1 FROM builds LIMIT ?1)";
const COUNT_STREAMS: &str = "SELECT count(*) FROM (SELECT 1 FROM streams LIMIT ?1)";
const COUNT_EVENTS: &str = "SELECT count(*) FROM (SELECT 1 FROM events LIMIT ?1)";
const PRUNE_PREFIX: &str = "DELETE FROM events WHERE instance=?1 AND boot=?2 AND sequence IN (SELECT sequence FROM events WHERE instance=?1 AND boot=?2 AND sequence<=?3 ORDER BY sequence LIMIT ?4)";

const RETENTION_WATERMARK: &str = "SELECT last_sequence FROM streams WHERE instance=?1 AND boot=?2";

/// Provisional logical row limits, not disk byte limits. No automatic eviction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreLimits {
    pub builds: u32,
    pub streams: u32,
    pub events: u32,
}
impl Default for StoreLimits {
    fn default() -> Self {
        Self { builds: 10_000, streams: 100_000, events: MAX_STORED_EVENTS as u32 }
    }
}

const TIMELINE_FIRST: &str = "SELECT sequence,kind,site FROM events INDEXED BY events_actor WHERE instance=?1 AND boot=?2 AND actor=?3 AND incarnation=?4 ORDER BY sequence LIMIT ?5";
const TIMELINE_AFTER: &str = "SELECT sequence,kind,site FROM events INDEXED BY events_actor WHERE instance=?1 AND boot=?2 AND actor=?3 AND incarnation=?4 AND sequence>?5 ORDER BY sequence LIMIT ?6";

/// Receipt for one committed retention transaction, not a persistent ledger.
/// Sequence bounds need not be contiguous. An unknown stream has no watermark.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionReceipt {
    pub removed: usize,
    pub first_removed: Option<u64>,
    pub last_removed: Option<u64>,
    pub stream_high_watermark: Option<u64>,
}

/// Counts since explicit migration; pre-migration deletion history is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionAccounting {
    pub baseline: u64,
    pub added: u64,
    pub removed: u64,
    pub retained: u64,
}

pub struct Store { conn: Connection }

#[derive(Debug, PartialEq, Eq)]
pub struct TimelineEvent {
    pub sequence: u64,
    pub kind: String,
    pub site: Option<u64>,
}
fn unpack(bytes: Vec<u8>) -> Result<u64, String> {
    let array: [u8; 8] = bytes.try_into().map_err(|_| "invalid stored ordinal")?;
    Ok(u64::from_be_bytes(array))
}
fn db(e: rusqlite::Error) -> String { e.to_string() }

// Deliberately strict local schema admission. Compare SQLite's stored DDL
// descriptors, not physical root page numbers or user_version alone.
const SCHEMA_MANIFEST: &str = "SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name LIMIT 33";
type SchemaRow = (String, String, String, Option<String>);
fn schema_manifest(conn: &Connection) -> Result<Vec<SchemaRow>, String> {
    let mut stmt = conn.prepare(SCHEMA_MANIFEST).map_err(db)?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(db)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db)
}
fn verify_schema(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db)?;
    let stored = schema_manifest(conn)?;
    // A store from before a kind of event stays readable and takes every other event.
    for newer in ["", ",'suspend','resume'", ",'catch','suspend','resume'"] {
        let schema = SCHEMA.replace(newer, "");
        let reference = Connection::open_in_memory().map_err(db)?;
        reference.execute_batch(&schema).map_err(db)?;
        match version {
            1 => {},
            2 => reference.execute_batch(LEDGER_SCHEMA).map_err(db)?,
            _ => return Err("unsupported store version".into()),
        }
        let expected = schema_manifest(&reference)?;
        if expected.len() < 33 && stored == expected { return Ok(()); }
    }
    Err("store schema descriptor mismatch".into())
}

 
// Bound full-store validation to the admitted logical profile before scanning.
fn verify_retention_rows(conn: &Connection, ledger: bool) -> Result<(), String> {
    let limits = StoreLimits::default();
    for (sql, limit) in [(COUNT_BUILDS, limits.builds), (COUNT_STREAMS, limits.streams), (COUNT_EVENTS, limits.events)] {
        let bound = i64::from(limit);
        let count: i64 = conn.query_row(sql, [bound+1], |r| r.get(0)).map_err(db)?;
        if count > bound { return Err("store row quota exceeded".into()); }
    }
    if ledger {
        let bound = i64::from(limits.streams);
        let count: i64 = conn.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM retention_ledger LIMIT ?1)",
            [bound+1], |r| r.get(0)).map_err(db)?;
        if count > bound { return Err("retention ledger row quota exceeded".into()); }
    }
    {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check").map_err(db)?;
        let mut rows = stmt.query([]).map_err(db)?;
        if rows.next().map_err(db)?.is_some() { return Err("store foreign key mismatch".into()); }
    }
    let invalid: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events e JOIN streams s ON e.instance=s.instance AND e.boot=s.boot WHERE e.sequence>s.last_sequence)",
        [], |r| r.get(0)).map_err(db)?;
    if invalid != 0 { return Err("store watermark mismatch".into()); }
    if ledger {
        let invalid: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM streams s LEFT JOIN retention_ledger l ON s.instance=l.instance AND s.boot=l.boot WHERE l.instance IS NULL OR l.baseline+l.added-l.removed!=(SELECT count(*) FROM events e WHERE e.instance=s.instance AND e.boot=s.boot))",
            [], |r| r.get(0)).map_err(db)?;
        if invalid != 0 { return Err("retention ledger conservation mismatch".into()); }
    }
    Ok(())
}

impl Store {
    /// The path must identify a trusted, application-owned local database.
    /// Unknown schema versions are rejected; no automatic migration.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::initialize(Connection::open(path).map_err(db)?)
    }
    /// Open an existing application-owned store without creating or modifying it.
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, String> {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db)?;
        conn.busy_timeout(std::time::Duration::from_secs(2)).map_err(db)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred).map_err(db)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db)?;
        if !matches!(version, 1 | 2) { return Err("unsupported store version".into()); }
        verify_schema(&tx)?;
        if version == 2 { verify_retention_rows(&tx, true)?; }
        tx.commit().map_err(db)?;
        Ok(Self { conn })
    }
    pub fn memory() -> Result<Self, String> {
        Self::initialize(Connection::open_in_memory().map_err(db)?)
    }
    fn initialize(mut conn: Connection) -> Result<Self, String> {
        conn.pragma_update(None, "foreign_keys", true).map_err(db)?;
        conn.busy_timeout(std::time::Duration::from_secs(2)).map_err(db)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db)?;
        match version {
            0 => {
                let objects: i64 = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema)",
                    [], |r| r.get(0)).map_err(db)?;
                if objects != 0 { return Err("nonempty unversioned database".into()); }
                tx.execute_batch(SCHEMA).map_err(db)?;
            }
            1 | 2 => {},
            _ => return Err("unsupported store version".into()),
        }
        verify_schema(&tx)?;
        if version == 2 { verify_retention_rows(&tx, true)?; }
        tx.commit().map_err(db)?;
        Ok(Self { conn })
    }

    /// Explicitly migrate a trusted, application-owned v1 store in place.
    /// No migration occurs on open. Stop other application versions before use.
    /// Version, schema, row limits, foreign keys and watermark consistency must pass.
    pub fn migrate_retention_ledger(&mut self) -> Result<(), String> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db)?;
        if version != 1 { return Err("migration requires version 1".into()); }
        verify_schema(&tx)?;
        verify_retention_rows(&tx, false)?;
        tx.execute_batch(LEDGER_SCHEMA).map_err(db)?;
        verify_schema(&tx)?;
        verify_retention_rows(&tx, true)?;
        tx.commit().map_err(db)
    }

    /// Read exact declared post-migration accounting for one stream.
    /// V1 stores reject; absent streams return None. Not historical completeness.
    pub fn retention_accounting(&mut self, instance: &str, boot: &str)
        -> Result<Option<RetentionAccounting>, String> {
        if ![instance, boot].iter().all(|s| id(s)) { return Err("invalid retention identity".into()); }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Deferred).map_err(db)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(db)?;
        if version != 2 { return Err("retention accounting requires version 2".into()); }
        let entry: Option<(i64,i64,i64,i64)> = tx.query_row(
            "SELECT l.baseline,l.added,l.removed,(SELECT count(*) FROM events e WHERE e.instance=s.instance AND e.boot=s.boot) FROM streams s LEFT JOIN retention_ledger l ON l.instance=s.instance AND l.boot=s.boot WHERE s.instance=?1 AND s.boot=?2",
            params![instance,boot], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db)?;
        let result = match entry {
            None => None,
            Some((b,i,d,r)) => {
                if [b,i,d,r].iter().any(|n| *n < 0) || b.checked_add(i) != r.checked_add(d) || b.checked_add(i).is_none() {
                    return Err("retention ledger conservation mismatch".into());
                }
                Some(RetentionAccounting { baseline: b as u64, added: i as u64, removed: d as u64, retained: r as u64 })
            }
        };
        tx.commit().map_err(db)?;
        Ok(result)
    }

    /// Parse the entire bounded capture before touching persistent state.
    /// Each stream is append-only; overlapping captures are rejected, not deduplicated.
    pub fn ingest(&mut self, reader: impl BufRead) -> Result<EventSummary, String> {
        self.ingest_with_limits(reader, StoreLimits::default())
    }

    /// Preserve the existing stricter event-count API and its hard upper cap.
    pub fn ingest_with_limit(&mut self, reader: impl BufRead, max_events: usize) -> Result<EventSummary, String> {
        if max_events == 0 || max_events > MAX_STORED_EVENTS {
            return Err("invalid storage event limit".into());
        }
        self.ingest_with_limits(reader, StoreLimits { events: max_events as u32, ..StoreLimits::default() })
    }

    /// Reject the complete capture if any logical row quota would be exceeded.
    /// Limits apply to this call and are not persistent configuration.
    pub fn ingest_with_limits(&mut self, reader: impl BufRead, limits: StoreLimits) -> Result<EventSummary, String> {
        let max = StoreLimits::default();
        if limits.builds == 0 || limits.streams == 0 || limits.events == 0 ||
            limits.builds > max.builds || limits.streams > max.streams || limits.events > max.events {
            return Err("invalid store row quota".into());
        }
        let (summary, records) = parse_capture(reader)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db)?;
        // Preserve main's admission-before-insertion rule and writer reservation.
        let remaining = i64::from(limits.events) - i64::try_from(records.len()).map_err(|_| "capture row count overflow")?;
        if remaining < 0 { return Err("storage event budget exceeded".into()); }
        let existing: i64 = tx.query_row(COUNT_EVENTS, [remaining + 1], |r| r.get(0)).map_err(db)?;
        if existing > remaining { return Err("storage event budget exceeded".into()); }
        for e in records {
            let b = &e.identity;
            tx.execute("INSERT INTO builds VALUES (?1,?2,?3,?4) ON CONFLICT(build) DO NOTHING",
                params![b.build,b.artifact,b.static_manifest,b.probe_map]).map_err(db)?;
            let previous: (String,String,String) = tx.query_row(
                "SELECT artifact,static_manifest,probe_map FROM builds WHERE build=?1",
                params![b.build], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(db)?;
            if previous != (b.artifact.clone(),b.static_manifest.clone(),b.probe_map.clone()) {
                return Err("stored build identity conflict".into());
            }
            let old: Option<(String,Vec<u8>)> = tx.query_row(
                "SELECT build,last_sequence FROM streams WHERE instance=?1 AND boot=?2",
                params![e.instance,e.boot], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(db)?;
            let seq = e.sequence.to_be_bytes();
            match old {
                Some((build,last)) => {
                    if build != b.build || e.sequence <= unpack(last)? {
                        return Err("stored stream identity or sequence conflict".into());
                    }
                    tx.execute("UPDATE streams SET last_sequence=?3 WHERE instance=?1 AND boot=?2",
                        params![e.instance,e.boot,&seq[..]]).map_err(db)?;
                }
                None => {
                    tx.execute("INSERT INTO streams VALUES (?1,?2,?3,?4)",
                        params![e.instance,e.boot,b.build,&seq[..]]).map_err(db)?;
                }
            }
            let inc = e.incarnation.to_be_bytes();
            let site = e.site.map(u64::to_be_bytes);
            tx.execute("INSERT INTO events VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![e.instance,e.boot,&seq[..],e.actor,&inc[..],e.kind,
                    site.as_ref().map(|s| &s[..])]).map_err(db)?;
        }
        // Event quota was checked before insertion. Identity rows can already
        // exist, so check those quotas after insertion in the same transaction.
        for (sql, limit) in [(COUNT_BUILDS, limits.builds), (COUNT_STREAMS, limits.streams)] {
            let bound = i64::from(limit);
            let count: i64 = tx.query_row(sql, [bound + 1], |r| r.get(0)).map_err(db)?;
            if count > bound { return Err("store row quota exceeded".into()); }
        }
        tx.commit().map_err(db)?;
        Ok(summary)
    }

    /// Explicit, bounded local retention. Remove only the oldest event rows
    /// in the exact selected stream through an inclusive sequence cutoff.
    /// Build/stream identities and high-water marks are never removed here.
    /// This is not an automatic eviction policy or a disk reclamation guarantee.
    pub fn prune_prefix(&mut self, instance: &str, boot: &str, through: u64, limit: usize) -> Result<usize, String> {
        Ok(self.prune_prefix_with_receipt(instance, boot, through, limit)?.removed)
    }

    /// Return exact observed removal bounds and the unchanged stream watermark.
    /// The receipt is returned only after commit. It is not persisted, and the
    /// sequence range is not evidence that every ordinal was present.
    pub fn prune_prefix_with_receipt(&mut self, instance: &str, boot: &str,
        through: u64, limit: usize) -> Result<RetentionReceipt, String> {
        if limit == 0 || limit > MAX_PRUNE { return Err("invalid retention limit".into()); }
        if ![instance, boot].iter().all(|s| id(s)) { return Err("invalid retention identity".into()); }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db)?;
        let seq = through.to_be_bytes();
        let watermark: Option<Vec<u8>> = tx.query_row(RETENTION_WATERMARK,
            params![instance, boot], |r| r.get(0)).optional().map_err(db)?;
        let mut receipt = RetentionReceipt { removed: 0, first_removed: None,
            last_removed: None, stream_high_watermark: watermark.map(unpack).transpose()? };
        {
            // RETURNING order is unspecified. Aggregate the actual deleted rows.
            let sql = format!("{PRUNE_PREFIX} RETURNING sequence");
            let mut stmt = tx.prepare(&sql).map_err(db)?;
            let mut rows = stmt.query(params![instance, boot, &seq[..], limit as i64]).map_err(db)?;
            while let Some(row) = rows.next().map_err(db)? {
                let n = unpack(row.get(0).map_err(db)?)?;
                if receipt.removed == limit || n > through ||
                    receipt.stream_high_watermark.is_none_or(|w| n > w) {
                    return Err("retention receipt invariant".into());
                }
                receipt.removed += 1;
                receipt.first_removed = Some(receipt.first_removed.map_or(n, |v| v.min(n)));
                receipt.last_removed = Some(receipt.last_removed.map_or(n, |v| v.max(n)));
            }
        }
        tx.commit().map_err(db)?;
        Ok(receipt)
    }

    /// Exact actor-incarnation timeline, ordered by local observed sequence only.
    /// No claim of completeness, provenance or causality. Limit is mandatory.
    pub fn timeline(&self, instance: &str, boot: &str, actor: &str,
        incarnation: u64, after: Option<u64>, limit: usize) -> Result<Vec<TimelineEvent>, String> {
        Self::timeline_on(&self.conn, instance, boot, actor, incarnation, after, limit)
    }

    /// Offline correlation only: require exact declared build identity and read
    /// the timeline in one SQLite snapshot. No digest authentication, source
    /// resolution, permission or completeness claim is made by this check.
    /// Missing stream and identity mismatch are errors, never empty success.
    #[allow(clippy::too_many_arguments)]
    pub fn timeline_for_identity(&mut self, expected: &BuildIdentity,
        instance: &str, boot: &str, actor: &str, incarnation: u64,
        after: Option<u64>, limit: usize) -> Result<Vec<TimelineEvent>, String> {
        if limit == 0 || limit > MAX_QUERY { return Err("invalid timeline limit".into()); }
        if ![instance, boot, actor].iter().all(|s| id(s)) { return Err("invalid timeline identity".into()); }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Deferred).map_err(db)?;
        let actual: Option<BuildIdentity> = tx.query_row(
            "SELECT b.build,b.artifact,b.static_manifest,b.probe_map FROM streams s JOIN builds b ON b.build=s.build WHERE s.instance=?1 AND s.boot=?2",
            params![instance,boot], |r| Ok(BuildIdentity {
                build: r.get(0)?, artifact: r.get(1)?, static_manifest: r.get(2)?, probe_map: r.get(3)?,
            })).optional().map_err(db)?;
        let actual = actual.ok_or("unknown declared stream identity")?;
        if &actual != expected { return Err("declared build identity mismatch".into()); }
        let rows = Self::timeline_on(&tx, instance, boot, actor, incarnation, after, limit)?;
        tx.commit().map_err(db)?;
        Ok(rows)
    }

    fn timeline_on(conn: &Connection, instance: &str, boot: &str, actor: &str,
        incarnation: u64, after: Option<u64>, limit: usize) -> Result<Vec<TimelineEvent>, String> {
        if limit == 0 || limit > MAX_QUERY { return Err("invalid timeline limit".into()); }
        if ![instance, boot, actor].iter().all(|s| id(s)) { return Err("invalid timeline identity".into()); }
        let inc = incarnation.to_be_bytes();
        let cursor = after.map(u64::to_be_bytes);
        // Separate the first page from a cursor page so the latter can seek
        // on the complete actor-incarnation key and exclusive sequence.
        let mut stmt = conn.prepare(if cursor.is_some() { TIMELINE_AFTER } else { TIMELINE_FIRST }).map_err(db)?;
        let mut rows = match cursor.as_ref() {
            Some(seq) => stmt.query(params![instance,boot,actor,&inc[..],&seq[..],limit as i64]),
            None => stmt.query(params![instance,boot,actor,&inc[..],limit as i64]),
        }.map_err(db)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(db)? {
            let sequence = unpack(r.get(0).map_err(db)?)?;
            let kind = r.get(1).map_err(db)?;
            let raw_site: Option<Vec<u8>> = r.get(2).map_err(db)?;
            out.push(TimelineEvent { sequence, kind, site: raw_site.map(unpack).transpose()? });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    #[test]
    fn canonical_schema_and_mutated_descriptors() {
        let canonical = Connection::open_in_memory().unwrap();
        canonical.execute_batch(SCHEMA).unwrap();
        assert!(Store::initialize(canonical).is_ok());
        for ddl in [
            "DROP INDEX events_actor",
            "CREATE INDEX extra ON events(actor)",
            "CREATE VIEW extra AS SELECT actor FROM events",
            "CREATE TABLE extra(x INTEGER)",
            "CREATE TRIGGER extra AFTER INSERT ON events BEGIN SELECT 1; END",
            "DROP INDEX events_actor; CREATE INDEX events_actor ON events(actor,sequence)",
        ] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.execute_batch(ddl).unwrap();
            assert!(Store::initialize(conn).is_err(), "accepted: {ddl}");
        }
    }
}
