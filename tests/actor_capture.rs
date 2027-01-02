//! From a recording to events that name the build and lead to AttoIndex, on files
//! that the real tools wrote for `slots.atto`: the recording of a program of
//! atto-source.cranelift, its map, the two digests of its build receipt, and the
//! pins of an index that `atto-index update --attoc orescranelift` made.
use atto_debugger::{actor_capture, read_actor_events, summarize_v1, ActorCapture};
use sha2::{Digest, Sha256};
use std::process::{Command, Stdio};

macro_rules! fixture { ($name:literal) => { include_str!(concat!("fixtures/native-actor-events/", $name)) } }
const EVENTS: &str = fixture!("slots.tsv");
const MAP: &str = fixture!("slots.map.json");
const RECEIPT: &str = fixture!("slots.receipt.json");
const PINS: &str = fixture!("slots.pins.json");

fn capture(events: &str, receipt: &str, map: &str, pins: &str) -> Result<ActorCapture, String> {
    actor_capture(&read_actor_events(events.as_bytes())?, events.as_bytes(), "demo-1", receipt.as_bytes(), map.as_bytes(), pins.as_bytes())
}
fn sha(text: &str) -> String { format!("{:x}", Sha256::digest(text.as_bytes())) }

#[test]
fn every_event_names_the_build_and_its_site() {
    let made = capture(EVENTS, RECEIPT, MAP, PINS).unwrap();
    let summary = summarize_v1(made.events.as_bytes()).unwrap();
    // This map is from before compilers listed every statement. It has none of Sink.
    assert_eq!((summary.events, summary.streams, summary.builds, summary.gap_intervals, summary.site_observations), (12, 1, 1, 0, 8));
    let rows: Vec<Vec<_>> = made.events.lines().map(|line| line.split('\t').collect()).collect();
    let program = EVENTS.lines().nth(1).unwrap().split('\t').nth(2).unwrap();
    let pins: serde_json::Value = serde_json::from_str(PINS).unwrap();
    for row in &rows {
        assert_eq!((row[1], row[4], row[5], row[6]), ("demo-1", program, pins["manifest_sha256"].as_str().unwrap(), sha(&made.probe_map).as_str()));
    }
    assert_eq!(rows[3][7..], ["3", "main", "1", "spawn", "2"]);
    assert_eq!(rows[5][7..], ["5", "Fan-1", "1", "send", "0"]);
    assert!(made.probe_map.contains("\n2\tslots.atto\tmain/0/site/3\n"), "{}", made.probe_map);
    // Another run is another boot of the same build, and another index is another build.
    let again = capture(&EVENTS.replace("\tFan\t", "\tFen\t"), RECEIPT, MAP, PINS).unwrap();
    let facts = pins["facts_sha256"].as_str().unwrap();
    let other = capture(EVENTS, RECEIPT, MAP, &PINS.replace(facts, &"0".repeat(64))).unwrap();
    let id = |made: &ActorCapture, column| made.events.split('\t').nth(column).unwrap().to_owned();
    assert!(id(&again, 2) != id(&made, 2) && id(&again, 3) == id(&made, 3));
    assert!(id(&other, 2) == id(&made, 2) && id(&other, 3) != id(&made, 3));
}

/// A turn, an end and a restart belong to no statement, but to `receive`.
#[test]
fn what_happens_between_statements_names_the_receive_function() {
    let made = capture(fixture!("breaker.tsv"), fixture!("breaker.receipt.json"), fixture!("breaker.map.json"), fixture!("breaker.pins.json")).unwrap();
    let rows: Vec<Vec<_>> = made.probe_map.lines().skip(1).map(|row| row.split('\t').collect()).collect();
    let (last, sites) = rows.split_last().unwrap();
    assert_eq!(last[1..], ["breaker.atto", "Breaker.receive/1"]);
    assert!(last[0] == sites.len().to_string() && sites.iter().all(|row| row[2].contains("/site/")));
    let mut seen = 0;
    for event in made.events.lines().map(|line| line.split('\t').collect::<Vec<_>>()) {
        if ["receive", "restart", "stop", "cancel"].contains(&event[10]) {
            assert_eq!(event[11], last[0], "{event:?}");
            seen += 1;
        } else {
            assert_ne!(event[11], last[0], "{event:?}");
        }
    }
    assert!(seen > 11);
    // The name of an actor that the compiler's map does not have leads nowhere.
    let other = capture(&fixture!("breaker.tsv").replace("\tBreaker\t", "\tOther\t"), fixture!("breaker.receipt.json"), fixture!("breaker.map.json"), fixture!("breaker.pins.json")).unwrap();
    assert!(!other.probe_map.contains("receive/1\n"));
    assert!(other.events.lines().filter(|line| line.contains("\treceive\t")).all(|line| line.ends_with("\t-")));
}

/// Where an actor failed leads to AttoIndex too.
#[test]
fn a_failure_names_its_site() {
    let made = capture(fixture!("breaker.tsv"), fixture!("breaker.receipt.json"), fixture!("breaker.map.json"), fixture!("breaker.pins.json")).unwrap();
    let failed: Vec<_> = made.events.lines().filter(|line| line.contains("\tpanic_notice\t"))
        .map(|line| line.rsplit('\t').next().unwrap()).collect();
    assert_eq!(failed.len(), 11);
    for (key, times) in [("halve/2/site/0", 1), ("pick/2/site/0", 1), ("Box.grow/1/site/0", 1), ("main/0/site/0", 0)] {
        let row = made.probe_map.lines().find(|line| line.ends_with(&format!("\tbreaker.atto\t{key}"))).unwrap();
        assert_eq!(failed.iter().filter(|site| row.starts_with(&format!("{site}\t"))).count(), times, "{key}");
    }
}

/// The library that resolves probes accepts the map, and asks the index for the site.
#[cfg(feature = "artifact-binding")]
#[test]
fn a_probe_leads_to_a_request_to_the_index() {
    use atto_debugger::{BuildIdentity, ByteMatchedSiteMap, IndexLookupState};
    // The digests of the program and of the index have to match real bytes here.
    let (program, manifest) = ("program", "manifest");
    let old = EVENTS.lines().nth(1).unwrap().split('\t').nth(2).unwrap();
    let pins: serde_json::Value = serde_json::from_str(PINS).unwrap();
    let made = capture(&EVENTS.replace(old, &sha(program)), &RECEIPT.replace(old, &sha(program)), MAP,
        &PINS.replace(pins["manifest_sha256"].as_str().unwrap(), &sha(manifest))).unwrap();
    let row: Vec<_> = made.events.lines().nth(3).unwrap().split('\t').collect();
    let identity = BuildIdentity { build: row[3].into(), artifact: row[4].into(), static_manifest: row[5].into(), probe_map: row[6].into() };
    let map = ByteMatchedSiteMap::from_bytes(identity.clone(), program.as_bytes(), manifest.as_bytes(), made.probe_map.as_bytes()).unwrap();
    let Ok(IndexLookupState::Request(request)) = map.index_lookup(&identity, row[11].parse().ok()) else { panic!("no request") };
    assert_eq!((request.site.unit.as_str(), request.site.local_id.as_str()), ("slots.atto", "main/0/site/3"));
    assert_eq!((Some(request.facts), Some(request.config)), (pins["facts_sha256"].as_str(), pins["config_sha256"].as_str()));
}

#[test]
fn files_that_do_not_belong_together_are_refused() {
    let digest = |text: &str, name: &str| {
        let from = text.find(&format!("\"{name}\"")).unwrap() + name.len() + 2;
        let at = from + text[from..].find('"').unwrap() + 1;
        text[at..at + 64].to_owned()
    };
    let zero = "0".repeat(64);
    let without = |text: &str, name: &str| text.replace(&digest(text, name), &zero);
    for (why, made) in [
        ("another program", capture(EVENTS, &without(RECEIPT, "binary_sha256"), MAP, PINS)),
        ("another object", capture(EVENTS, &without(RECEIPT, "compiled_source_object_sha256"), MAP, PINS)),
        ("other statements", capture(EVENTS, RECEIPT, &MAP.replacen("\"line\":25", "\"line\":26", 1), PINS)),
        ("another version of slots.atto", capture(EVENTS, RECEIPT, MAP, &without(PINS, "source_sha256"))),
        ("another version of slots.atto", capture(EVENTS, RECEIPT, MAP, &PINS.replace("\"slots.atto\":", "\"other.atto\":"))),
        ("does not know the site", capture(EVENTS, RECEIPT, MAP, &PINS.replacen("::main/0/site/3\"", "::main/0/site/9\"", 1))),
        ("`facts_sha256`", capture(EVENTS, RECEIPT, MAP, &PINS.replace("facts_sha256", "facts"))),
        ("one code image", capture(fixture!("family.tsv"), RECEIPT, MAP, PINS)),
        ("one code image", capture(&EVENTS.replacen("actor\t", &format!("image\t2\t{zero}\t-\nactor\t"), 1), RECEIPT, MAP, PINS)),
        ("the index pins", capture(EVENTS, RECEIPT, MAP, "")),
    ] {
        let error = made.expect_err(why);
        assert!(error.contains(why), "{why}: {error}");
    }
}

#[test]
fn the_command_writes_both_files_or_none() {
    let here = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/native-actor-events/slots");
    let out = std::env::temp_dir().join(format!("atto-probes-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let run = |instance: &str, map: &str| {
        let input = std::fs::File::open(format!("{here}.tsv")).unwrap();
        Command::new(env!("CARGO_BIN_EXE_atto-debugger")).stdin(Stdio::from(input))
            .args(["actor-capture", instance, &format!("{here}.receipt.json"), map, &format!("{here}.pins.json")]).arg(&out).output().unwrap()
    };
    let map = format!("{here}.map.json");
    for (instance, map) in [("demo 1", map.as_str()), ("demo-1", &format!("{here}.pins.json"))] {
        let made = run(instance, map);
        assert!(made.status.code() == Some(1) && made.stdout.is_empty() && !made.stderr.is_empty() && !out.exists());
    }
    let expected = capture(EVENTS, RECEIPT, MAP, PINS).unwrap();
    let made = run("demo-1", &map);
    assert_eq!((made.status.code(), String::from_utf8(made.stdout).unwrap()), (Some(0), expected.events));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), expected.probe_map);
    // The map of another capture is not overwritten.
    assert_eq!(run("demo-1", &map).status.code(), Some(1));
    std::fs::remove_file(out).unwrap();
}
