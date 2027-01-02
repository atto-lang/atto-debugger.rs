//! The reader of actor events, on files that compiled programs wrote: version 1
//! from guests of atto-source.llvm (family, pressure) and atto-source.cranelift
//! (failures), and from atto-source.cranelift, with their maps, version 2 (slots)
//! version 3 (breaker, whose actors fail in every way), version 4 (catches,
//! whose actor goes on from failures) and version 5 (waits).
use atto_debugger::{read_actor_events, ActorEventKind, ActorSites, ActorState, FailureReason::*};
use std::io::Write;
use std::process::{Command, Stdio};

const FAMILY: &str = include_str!("fixtures/native-actor-events/family.tsv");
const FAILURES: &str = include_str!("fixtures/native-actor-events/failures.tsv");
const PRESSURE: &str = include_str!("fixtures/native-actor-events/pressure.tsv");

const SLOTS: &str = include_str!("fixtures/native-actor-events/slots.tsv");
const BREAKER: &str = include_str!("fixtures/native-actor-events/breaker.tsv");
const BREAKER_MAP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/breaker.map.json");
const MAIN_FAILS: &str = include_str!("fixtures/native-actor-events/main-fails.tsv");
const MAIN_FAILS_MAP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/main-fails.map.json");
const CATCHES: &str = include_str!("fixtures/native-actor-events/catches.tsv");
const CATCHES_MAP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/catches.map.json");
const WAITS: &str = include_str!("fixtures/native-actor-events/waits.tsv");
const WAITS_MAP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/waits.map.json");
const MAP: &str = include_str!("fixtures/native-actor-events/slots.map.json");
const MAP_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/slots.map.json");

fn cli(args: &[&str], input: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atto-debugger"))
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().expect("start offline CLI");
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes()); // it may have refused its arguments
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}
fn refused(text: &str) -> bool { read_actor_events(text.as_bytes()).is_err() }

#[test]
fn prints_what_the_actors_did() {
    for (args, input, expected) in [
        (&["actors"][..], FAMILY, include_str!("fixtures/native-actor-events/family.actors")),
        (&["actors"], FAILURES, include_str!("fixtures/native-actor-events/failures.actors")),
        (&["actors"], PRESSURE, include_str!("fixtures/native-actor-events/pressure.actors")),
        (&["actor-timeline"], FAILURES, include_str!("fixtures/native-actor-events/failures.timeline")),
        (&["actor-timeline", "4"], FAMILY, include_str!("fixtures/native-actor-events/family.timeline-4")),
        (&["actors"], SLOTS, include_str!("fixtures/native-actor-events/slots.actors")),
        (&["actor-timeline", "--sites", MAP_PATH], SLOTS, include_str!("fixtures/native-actor-events/slots.timeline")),
        (&["actor-timeline", "--sites", BREAKER_MAP], BREAKER, include_str!("fixtures/native-actor-events/breaker.timeline")),
        (&["actor-timeline", "--sites", MAIN_FAILS_MAP], MAIN_FAILS, include_str!("fixtures/native-actor-events/main-fails.timeline")),
        (&["actor-timeline", "--sites", CATCHES_MAP], CATCHES, include_str!("fixtures/native-actor-events/catches.timeline")),
        (&["actors"], CATCHES, include_str!("fixtures/native-actor-events/catches.actors")),
        (&["actor-timeline", "--sites", WAITS_MAP], WAITS, include_str!("fixtures/native-actor-events/waits.timeline")),
        (&["actors"], WAITS, include_str!("fixtures/native-actor-events/waits.actors")),
        (&["actors"], MAIN_FAILS, include_str!("fixtures/native-actor-events/main-fails.actors")),
    ] {
        assert_eq!(cli(args, input), (0, expected.into(), String::new()), "{args:?}");
    }
}

#[test]
fn a_failed_actor_leaves_a_message_behind() {
    let log = read_actor_events(FAILURES.as_bytes()).unwrap();
    let fragile = &log.actors[&1];
    assert_eq!((fragile.state, fragile.incarnation, fragile.failures, fragile.received, fragile.unreceived),
        (ActorState::Failed, 4, 4, 5, Some(1)));
    assert!(log.timeline(None, &[]).unwrap().contains("send 5 to Fragile#1, never received\n"));
}

#[test]
fn dropped_events_are_unknown_and_not_zero() {
    let log = read_actor_events(PRESSURE.as_bytes()).unwrap();
    assert!(log.actors[&0].dropped > 0 && log.actors[&1].dropped > 0);
    assert_eq!((log.actors[&1].spawned_by, log.actors[&1].unreceived), (None, None));
    assert!(!log.timeline(None, &[]).unwrap().contains("never received"));
}

/// A slot is reserved before its actor is spawned, and takes messages already.
#[test]
fn a_reserved_actor_can_have_mail_before_it_is_spawned() {
    let log = read_actor_events(SLOTS.as_bytes()).unwrap();
    assert!(SLOTS.find("send\t1\t0").unwrap() < SLOTS.find("spawn\t1\t").unwrap());
    assert_eq!((log.actors[&1].spawned_by, log.actors[&1].received), (Some(0), 1));
    // But it runs only after that.
    assert!(refused(&SLOTS.replacen("event\t1\t0\t1\t1\tspawn\t2\t-\t3", "event\t1\t2\t1\t1\treceive\t-\t0\t-", 1)));
}

#[test]
fn a_map_must_be_the_one_of_the_recording() {
    let log = read_actor_events(SLOTS.as_bytes()).unwrap();
    let shown = |map: &str| log.timeline(None, &[ActorSites::read(map.as_bytes())?]);
    assert!(shown(MAP).unwrap().contains("spawn Fan#1\tslots.atto:25:7\n"));
    for (from, to) in [("\"line\":25", "\"line\":26"), ("main/0/site/3", "main/0/site/4"), ("sha256:f", "sha256:e")] {
        assert!(MAP.contains(from), "{from}");
        assert!(shown(&MAP.replacen(from, to, 1)).is_err(), "{to}");
    }
    assert!(ActorSites::read(b"{}").is_err() && ActorSites::read(&MAP.as_bytes()[1..]).is_err());
    // Version 1 and a guest that says nothing have no statements.
    let old = read_actor_events(FAMILY.as_bytes()).unwrap();
    assert!(old.timeline(None, &[ActorSites::read(MAP.as_bytes()).unwrap()]).is_err());
    // A row that the map does not have.
    let row = SLOTS.replacen("spawn\t2\t-\t3", "spawn\t2\t-\t4", 1);
    let log = read_actor_events(row.as_bytes()).unwrap();
    assert!(log.timeline(None, &[ActorSites::read(MAP.as_bytes()).unwrap()]).is_err());
}

#[test]
fn a_damaged_file_is_refused() {
    for text in [FAMILY, FAILURES, PRESSURE, SLOTS, BREAKER, MAIN_FAILS, CATCHES] {
        let lines: Vec<_> = text.lines().collect();
        let join = |lines: &[&str]| lines.join("\n") + "\n";
        assert!(!refused(&join(&lines)));
        // Every line of a short file, every seventh of the long one.
        for at in (0..lines.len()).step_by(if lines.len() > 100 { 7 } else { 1 }) {
            let mut less = lines.clone();
            less.remove(at);
            assert!(refused(&join(&less)), "without line {}", at + 1);
            let mut twice = lines.clone();
            twice.insert(at, lines[at]);
            assert!(refused(&join(&twice)), "line {} twice", at + 1);
            // The order of the actor lines means nothing.
            if at + 1 < lines.len() && !(lines[at].starts_with("actor") && lines[at + 1].starts_with("actor")) {
                let mut swapped = lines.clone();
                swapped.swap(at, at + 1);
                assert!(refused(&join(&swapped)), "line {} after the next", at + 1);
            }
        }
    }
    for end in 0..FAMILY.len() { assert!(refused(&FAMILY[..end]), "only {end} bytes"); }
}

#[test]
fn impossible_events_are_refused() {
    for (from, to) in [
        ("actor-events-v1\n", "actor-events-v2\n"), // has no statements
        ("actor-events-v1\n", "actor-events-v3\n"),
        ("actor-events-v1\n", "actor-events-v4\n"),
        ("actor-events-v1\n", "actor-events-v5\n"),
        ("actor\t4\tChild\t3\t0", "actor\t4\tCh\u{1b}ild\t3\t0"),       // would reach the terminal
        ("actor\t4\tChild\t3\t0", "actor\t4\tChild\t4\t0"),
        ("actor\t0\tmain", "actor\t7\tmain"),
        ("event\t0\t", "event\t00\t"),
        ("event\t9\t1\t1", "event\t10\t1\t1"),                           // a gap, but nothing was dropped
        ("event\t9\t1\t1", "event\t9\t1\t2"),                            // another incarnation without a restart
        ("1\tspawn\t4\t-", "1\tsend\t4\t9"),                             // nobody spawned the actor
        ("1\tspawn\t4\t-", "1\tspawn\t1\t-"),                            // spawned twice
        ("1\tsend\t4\t0", "1\tsend\t4\t1"),                              // the same message twice
        ("event\t6\t4\t1\t1\treceive\t-\t0", "event\t6\t4\t1\t1\treceive\t-\t7"), // never sent
        ("event\t7\t4\t1\t1\treceive\t-\t1", "event\t7\t4\t1\t1\tstop\t-\t-"),    // it goes on after its end
        ("event\t7\t4\t1\t1\treceive\t-\t1", "event\t7\t4\t2\t1\trestart\t-\t-"), // no failure before it
        ("1\tstop\t-\t-", "1\tpaused\t-\t-"),
    ] {
        assert!(FAMILY.contains(from), "{from:?}");
        assert!(refused(&FAMILY.replacen(from, to, 1)), "{to:?}");
    }
}

#[test]
fn statements_need_a_list_and_a_call() {
    for (from, to) in [
        ("receive\t-\t0\t-", "receive\t-\t0\t1"),
        ("spawn\t2\t-\t3", "spawn\t2\t-"),
        ("event\t0\t0\t1\t1\t", "event\t0\t0\t1\t2\t"),
        ("image\t1\t", "image\t1\tg"),
        ("image\t1\t", "image\t2\t"),
        ("\t7566ad28", "\t-566ad28"),
        ("\t7566ad28eec8518ed4a654d78c1055c7c5c51ebef15d2606218bd1b7d5d5dfe9", "\t-"), // statements of no list
        ("\t7566ad28eec8518ed4a654d78c1055c7c5c51ebef15d2606218bd1b7d5d5dfe9", ""),
    ] {
        assert!(SLOTS.contains(from), "{from:?}");
        assert!(refused(&SLOTS.replacen(from, to, 1)), "{to:?}");
    }
}

#[test]
fn a_catch_names_where_it_began_and_is_no_failure() {
    let log = read_actor_events(CATCHES.as_bytes()).unwrap();
    assert_eq!((log.actors[&0].failures, log.actors[&1].failures, log.actors[&1].incarnation), (0, 1, 2));
    let caught: Vec<_> = log.events.iter().filter(|e| e.kind == ActorEventKind::Catch).collect();
    assert_eq!(caught.len(), 9);
    assert!(caught.iter().all(|e| e.site.is_some() && e.reason.is_some() && e.origin.is_some()));
    let overflow = "event\t14\t1\t1\t1\tcatch\t-\t-\t35\toverflow\t36";
    for (to, wrong) in [
        ("event\t14\t1\t1\t1\tcatch\t-\t-\t35\t-\t-", false), // the program did not say
        ("event\t14\t1\t1\t1\tcatch\t-\t-\t35\toverflow\t-", true),
        ("event\t14\t1\t1\t1\tcatch\t-\t-\t35\t-\t36", true),
        ("event\t14\t1\t1\t1\tcatch\t-\t-\t-\toverflow\t36", true),
        ("event\t14\t1\t1\t1\tcatch\t-\t2\t35\toverflow\t36", true),
        ("event\t14\t1\t1\t1\tcatch\t-\t-\t35\toverflow", true),
        ("event\t14\t1\t1\t1\tpanic_notice\t-\t-\t35\toverflow\t36", true),
    ] {
        assert!(CATCHES.contains(overflow));
        assert_eq!(refused(&CATCHES.replacen(overflow, to, 1)), wrong, "{to:?}");
    }
    // What an actor catches after it failed, in a cleanup, does not hide the failure.
    let swapped = CATCHES.replacen("event\t16\t", "event\tx\t", 1).replacen("event\t17\t", "event\t16\t", 1).replacen("event\tx\t", "event\t17\t", 1);
    let mut lines: Vec<_> = swapped.lines().collect();
    let at = lines.iter().position(|line| line.starts_with("event\t17\t")).unwrap();
    lines.swap(at, at + 1);
    assert!(!refused(&(lines.join("\n") + "\n")));
    // Version 3 has no such event.
    let old: String = CATCHES.replacen("-v4", "-v3", 1).lines()
        .map(|line| if line.starts_with("event") { line.rsplit_once('\t').unwrap().0.to_owned() + "\n" } else { format!("{line}\n") }).collect();
    assert!(refused(&old));
}

#[test]
fn a_wait_begins_once_and_ends_once() {
    let log = read_actor_events(WAITS.as_bytes()).unwrap();
    let count = |kind| log.events.iter().filter(|e| e.kind == kind).count();
    assert_eq!((count(ActorEventKind::Suspend), count(ActorEventKind::Resume)), (15, 15));
    let (suspend, resume) = ("event\t8\t1\t1\t1\tsuspend\t-\t0\t1\t-\t-", "event\t14\t1\t1\t1\tresume\t-\t1\t1\t-\t-");
    for (from, to, wrong) in [
        (suspend, "event\t8\t1\t1\t1\tsuspend\t-\t0\t-\t-\t-", false), // the program did not say
        (suspend, "event\t8\t1\t1\t1\tsuspend\t-\t1\t1\t-\t-", true), // not received yet
        (suspend, "event\t8\t1\t1\t1\tresume\t-\t0\t1\t-\t-", true),
        (suspend, "event\t8\t1\t1\t1\tsuspend\t1\t0\t1\t-\t-", true),
        (suspend, "event\t8\t1\t1\t1\tsuspend\t-\t0\t1\tthrow\t-", true),
        (suspend, "event\t8\t1\t1\t1\tsuspend\t-\t0\t1\t-\t1", true),
        (resume, "event\t14\t1\t1\t1\tresume\t-\t2\t1\t-\t-", true),
        (resume, "event\t14\t1\t1\t1\tsuspend\t-\t1\t1\t-\t-", true),
        ("event\t4\t0\t1\t1\tsuspend\t-\t-", "event\t4\t0\t1\t1\tsuspend\t-\t0", true), // main has no messages
        ("-v5", "-v4", true),
    ] {
        assert!(WAITS.contains(from), "{from:?}");
        assert_eq!(refused(&WAITS.replacen(from, to, 1)), wrong, "{to:?}");
    }
    // What dropped the start of a wait still has its end.
    let late = WAITS.replacen("Worker\t31\t0", "Worker\t29\t2", 1);
    let late: String = late.lines().filter(|line| !line.starts_with("event\t5\t") && !line.starts_with("event\t8\t"))
        .map(|line| line.replace("end\t39", "end\t37") + "\n").collect();
    assert!(!refused(&late));
}

/// A wait that was given up is no longer there after a restart.
#[test]
fn a_restart_gives_up_the_waits_of_an_actor() {
    let text = format!("atto-actor-events-v5\nimage\t1\t{}\t-\nactor\t0\tmain\t3\t0\nactor\t1\tA\t8\t0\n", "a".repeat(64)) +
        &["0\t0\t1\t1\tspawn\t1\t-", "1\t0\t1\t1\tsend\t1\t0", "2\t0\t1\t1\tsend\t1\t1", "3\t1\t1\t1\treceive\t-\t0", "4\t1\t1\t1\tsuspend\t-\t0",
          "5\t1\t1\t1\treceive\t-\t1", "6\t1\t1\t1\tpanic_notice\t-\t-", "7\t1\t2\t1\trestart\t-\t-", "8\t1\t2\t1\tsuspend\t-\t-",
          "9\t1\t2\t1\tresume\t-\t-", "10\t1\t2\t1\tstop\t-\t-"].map(|event| format!("event\t{event}\t-\t-\t-\n")).concat() + "end\t11\n";
    let shown = read_actor_events(text.as_bytes()).unwrap().timeline(Some(1), &[]).unwrap();
    assert!(shown.contains("4\tA#1\twaits in receive 0, never went on\n") && shown.contains("8\tA#1\twaits\n"), "{shown}");
    assert!(refused(&text.replacen("resume\t-\t-", "resume\t-\t0", 1)));
}

#[test]
fn main_fails_once_and_then_does_nothing() {
    assert_eq!(read_actor_events(MAIN_FAILS.as_bytes()).unwrap().actors[&0].failures, 1);
    for (from, to) in [
        ("event\t3\t0\t1\t1\tsend\t1\t2\t4\t-", "event\t3\t0\t1\t1\tpanic_notice\t-\t-\t4\tthrow"),
        ("event\t4\t0\t1\t1\tpanic_notice\t-\t-\t7\tdivision_by_zero", "event\t4\t0\t2\t1\trestart\t-\t-\t-\t-"),
        ("event\t4\t0\t1\t1\tpanic_notice\t-\t-\t7\tdivision_by_zero", "event\t4\t0\t1\t1\tstop\t-\t-\t-\t-"),
    ] {
        assert!(MAIN_FAILS.contains(from), "{from:?}");
        assert!(refused(&MAIN_FAILS.replacen(from, to, 1)), "{to:?}");
    }
}

#[test]
fn a_failure_has_a_reason_and_a_statement_or_neither() {
    let failures: Vec<_> = read_actor_events(BREAKER.as_bytes()).unwrap().events.into_iter()
        .filter(|event| event.kind == ActorEventKind::PanicNotice).collect();
    assert!(failures.len() == 11 && failures.iter().all(|event| event.site.is_some()));
    for reason in [Throw, Raise, Panic, Overflow, DivisionByZero, ShiftCount, OutOfBounds, Other] {
        assert!(failures.iter().any(|event| event.reason == Some(reason)), "{reason:?}");
    }
    let line = BREAKER.lines().find(|line| line.ends_with("\toverflow")).unwrap();
    let start = line.split("\tpanic_notice\t").next().unwrap();
    let with = |end: &str| BREAKER.replacen(line, &format!("{start}\t{end}"), 1);
    // The guest may have said nothing.
    let silent = with("panic_notice\t-\t-\t-\t-");
    assert!(read_actor_events(silent.as_bytes()).unwrap().timeline(None, &[]).unwrap().contains("\tfailed\n"));
    for end in ["panic_notice\t-\t-\t0\t-", "panic_notice\t-\t-\t-\toverflow", "panic_notice\t-\t-\t0\tboredom",
        "panic_notice\t-\t-\t0", "panic_notice\t-\t-\t0\t", "stop\t-\t-\t-\toverflow", "stop\t-\t-\t0\t-"] {
        assert!(refused(&with(end)), "{end:?}");
    }
    // Version 2 knew no statement of a failure.
    let old = SLOTS.replacen("receive\t-\t0\t-", "panic_notice\t-\t-\t0", 1);
    assert!(old != SLOTS && refused(&old));
}

#[test]
fn wrong_use_prints_no_partial_result() {
    let cut = &FAMILY[..FAMILY.len() - 1];
    for (args, input, code) in [
        (&["actors"][..], cut, 1),
        (&["actor-timeline", "9"], FAMILY, 1),
        (&["actor-timeline", "Child"], FAMILY, 2),
        (&["actors", "4"], FAMILY, 2),
        (&["actors", "--sites", MAP_PATH], SLOTS, 2),
        (&["actor-timeline", "--sites"], SLOTS, 2),
        (&["actor-timeline", "--sites", MAP_PATH], FAMILY, 1),
    ] {
        let (status, out, err) = cli(args, input);
        assert!(status == code && out.is_empty() && !err.is_empty(), "{args:?}");
    }
}
