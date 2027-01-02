//! Offline CLI adapter. All parsing lives in the shared library.
use atto_debugger::{actor_capture, ImageFiles, read_actor_events, ActorSites, summarize, compare_guest, check_space_turns, launch_intent, summarize_v1};
use std::io;

const HELP: &str = "AttoDebugger (offline diagnostic analysis)\n\nCommands:\n  summarize < capture.tsv\n  summarize-v1 < capture.tsv\n  compare-guest < receipts.tsv\n  check-space-turns < turns.tsv\n  actors < actor-events.tsv\n  actor-timeline [ACTOR] [--sites MAP.json]... < actor-events.tsv\n  actor-capture INSTANCE RECEIPT.json MAP.json PINS.json NEW_PROBE_MAP [MAP.json PINS.json NEW_PROBE_MAP]... < actor-events.tsv > capture.tsv\n  plan-launch --capability=dynamic [--debugger]\n\nOptional sqlite-store commands: ingest-v1 DB < capture.tsv; timeline DB INSTANCE BOOT ACTOR INCARNATION AFTER_OR_DASH LIMIT\nNo live attachment or listener is implemented.\n";

fn main() {
    let args = match std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(args) => args,
        Err(_) => {
            eprintln!("invalid command arguments: expected UTF-8");
            std::process::exit(2);
        }
    };
    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        print!("{HELP}");
        return;
    }
    if args == ["--version"] || args == ["-V"] {
        println!("atto-debugger {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.first().map(String::as_str) == Some("plan-launch") {
        match launch_intent(&args[1..]) {
            Ok(intent) => println!("intent={intent:?} capability=declared_only listener_started=false authorization=unverified"),
            Err(e) => { eprintln!("invalid launch options: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args == ["check-space-turns"] {
        match check_space_turns(io::stdin().lock()) {
            Ok(n) => println!("declared_completed_turns={n} exclusive_in_observed_trace=true provenance=unverified completeness=unknown guest_parity_certified=false"),
            Err(e) => { eprintln!("invalid trace: {e}"); std::process::exit(1); }
        }
        return;
    }
    if matches!(args.first().map(String::as_str), Some("actors" | "actor-timeline" | "actor-capture")) {
        match if args[0] == "actor-capture" { capture_command(&args[1..]) } else { actor_command(&args) } {
            Ok(text) => print!("{text}"),
            Err((code, e)) => { eprintln!("{e}"); std::process::exit(code); }
        }
        return;
    }
    if args == ["compare-guest"] {
        match compare_guest(io::stdin().lock()) {
            Ok(()) => println!("declared_outcomes_match=true provenance=unverified guest_parity_certified=false"),
            Err(e) => { eprintln!("invalid receipt: {e}"); std::process::exit(1); }
        }
        return;
    }
    if matches!(args.first().map(String::as_str), Some("ingest-v1" | "timeline")) {
        #[cfg(feature = "sqlite-store")]
        {
            if let Err(e) = storage_command(&args) {
                eprintln!("storage error: {e}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "sqlite-store"))]
        {
            eprintln!("storage commands require the sqlite-store feature");
            std::process::exit(2);
        }
    }
    if args == ["summarize-v1"] {
        match summarize_v1(io::stdin().lock()) {
            Ok(s) => println!("events={} streams={} actor_incarnations={} sequence_gap_intervals={} declared_builds={} declared_site_observations={} provenance=unverified completeness=unknown site_resolution=unverified",
                s.events, s.streams, s.actor_incarnations, s.gap_intervals, s.builds, s.site_observations),
            Err(e) => { eprintln!("invalid v1 capture: {e}"); std::process::exit(1); }
        }
        return;
    }
    if args != ["summarize"] {
        eprintln!("usage: atto-debugger summarize < capture.tsv | atto-debugger summarize-v1 < capture.tsv | atto-debugger compare-guest < receipts.tsv | atto-debugger check-space-turns < turns.tsv | atto-debugger plan-launch --capability=dynamic [--debugger]");
        std::process::exit(2);
    }
    match summarize(io::stdin().lock()) {
        Ok(s) => {
            println!("events={} streams={} actor_incarnations={} sequence_gap_intervals={}",
                s.events, s.streams, s.actors, s.sequence_gaps);
            for (kind, count) in s.counts { println!("{kind}={count}"); }
            println!("evidence=observed_only completeness=unknown provenance=unverified");
        }
        Err(e) => { eprintln!("invalid capture: {e}"); std::process::exit(1); }
    }
}

/// What to print, or the exit status and why.
fn actor_command(args: &[String]) -> Result<String, (i32, String)> {
    const USAGE: &str = "usage: atto-debugger actors < FILE | atto-debugger actor-timeline [ACTOR] [--sites MAP.json]... < FILE";
    let timeline = args[0] == "actor-timeline";
    let (mut only, mut sites) = (None, Vec::new());
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        if timeline && arg == "--sites" {
            let path = rest.next().ok_or((2, USAGE.to_string()))?;
            let map = std::fs::read(path).map_err(|e| (1, format!("{path}: {e}")))?;
            sites.push(ActorSites::read(&map).map_err(|e| (1, format!("{path} is no map: {e}")))?);
        } else if timeline && only.is_none() && !arg.starts_with('-') {
            only = Some(arg.parse().map_err(|_| (2, "expected the number of an actor: `2` for Worker#2, `0` for main".to_string()))?);
        } else {
            return Err((2, USAGE.into()));
        }
    }
    let log = read_actor_events(io::stdin().lock()).map_err(|e| (1, format!("invalid actor events: {e}")))?;
    if timeline { log.timeline(only, &sites).map_err(|e| (1, e)) } else { Ok(log.table()) }
}

/// Names the build and the AttoIndex sites of a recording.
fn capture_command(args: &[String]) -> Result<String, (i32, String)> {
    const USAGE: &str = "usage: atto-debugger actor-capture INSTANCE build-receipt.json MAP.json PINS.json NEW_PROBE_MAP [MAP.json PINS.json NEW_PROBE_MAP]... < FILE
The last three again for each code image that a hot upgrade loaded, by rising number.";
    let (instance, receipt, images) = match args {
        [instance, receipt, images @ ..] if !images.is_empty() && images.len() % 3 == 0 => (instance, receipt, images),
        _ => return Err((2, USAGE.into())),
    };
    let read = |path: &String| std::fs::read(path).map_err(|e| (1, format!("{path}: {e}")));
    let mut recording = Vec::new();
    io::Read::read_to_end(&mut io::stdin().lock(), &mut recording).map_err(|e| (1, e.to_string()))?;
    let log = read_actor_events(recording.as_slice()).map_err(|e| (1, format!("invalid actor events: {e}")))?;
    let inputs = images.chunks(3).map(|one| Ok((read(&one[0])?, read(&one[1])?))).collect::<Result<Vec<_>, _>>()?;
    let files: Vec<_> = inputs.iter().map(|(map, pins)| ImageFiles { map, pins }).collect();
    let capture = actor_capture(&log, &recording, instance, &read(receipt)?, &files).map_err(|e| (1, e))?;
    // All of them are new files, or none is written.
    let outputs: Vec<_> = images.chunks(3).map(|one| &one[2]).collect();
    let mut made = Vec::new();
    for (out, probe_map) in outputs.iter().zip(&capture.probe_maps) {
        let written = std::fs::File::create_new(out).inspect(|_| made.push(out))
            .and_then(|mut file| io::Write::write_all(&mut file, probe_map.as_bytes()));
        if let Err(e) = written {
            for out in made { let _ = std::fs::remove_file(out); }
            return Err((1, format!("{out}: {e}")));
        }
    }
    Ok(capture.events)
}

#[cfg(feature = "sqlite-store")]
fn storage_command(args: &[String]) -> Result<(), String> {
    use atto_debugger::Store;
    fn number(s: &str) -> Result<u64, String> {
        if s.is_empty() || (s.len()>1 && s.starts_with('0')) ||
            !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err("noncanonical unsigned decimal".into());
        }
        s.parse().map_err(|_| "invalid unsigned decimal".into())
    }
    match args {
        [command, path] if command == "ingest-v1" => {
            let mut store = Store::open(path)?;
            let result = store.ingest(io::stdin().lock())?;
            println!("committed_events={} capture_streams={} provenance=unverified completeness=unknown",
                result.events, result.streams);
        }
        [command,path,instance,boot,actor,incarnation,after,limit] if command == "timeline" => {
            let inc = number(incarnation)?;
            let after = if after == "-" { None } else { Some(number(after)?) };
            let limit = usize::try_from(number(limit)?).map_err(|_| "invalid limit")?;
            let store = Store::open_read_only(path)?;
            let events = store.timeline(instance,boot,actor,inc,after,limit)?;
            println!("provenance=unverified completeness=unknown order=local_sequence site_resolution=unverified");
            println!("sequence\tkind\tprobe_ordinal");
            for e in events {
                println!("{}\t{}\t{}",e.sequence,e.kind,e.site.map_or_else(|| "-".into(), |n| n.to_string()));
            }
        }
        _ => return Err("expected ingest-v1 DB or timeline DB INSTANCE BOOT ACTOR INCARNATION AFTER_OR_DASH LIMIT".into()),
    }
    Ok(())
}
