//! The C interface that compiled programs call, used the way compiler output
//! uses it: one armed byte per line, a linked list of frames, 64-bit values.
#![cfg(unix)]

use atto_debug_native::{__atto_dbg_fire_v1, __atto_dbg_start_v1, FrameV1, ImageV1};
use atto_debug_proto::*;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

// The same layout as AttoDbgImageV1 and AttoDbgFrameV1 in runtime/debug_probes_v1.h.
#[repr(C)]
struct Image { abi_version: u32, site_count: u32, armed: *const AtomicU8, manifest: *const u8, manifest_len: u64 }
#[repr(C)]
struct Frame { previous: *const Frame, function_site: u32, current_site: u32 }

static ARMED: [AtomicU8; 3] = [const { AtomicU8::new(0) }; 3];
static STOP: AtomicBool = AtomicBool::new(false);

fn guest() {
    let mut n = -3i64;
    while !STOP.load(Relaxed) {
        let outer = Frame { previous: std::ptr::null(), function_site: 0, current_site: 0 };
        for (site, values) in [(1u32, vec![n]), (2, vec![n, (n > 0) as i64])] {
            let frame = Frame { previous: &outer, function_site: 1, current_site: site };
            if ARMED[site as usize].load(Relaxed) != 0 {
                unsafe { __atto_dbg_fire_v1(site, values.as_ptr(), values.len() as u32, (&raw const frame).cast::<FrameV1>()) };
            }
        }
        n += 1;
        std::thread::yield_now();
    }
}

#[test]
fn a_debugger_stops_a_program_through_the_c_interface() {
    let manifest = r#"{"format":"atto-debug-image-v1","compiler":"test@1","file":"lane.atto","source_sha256":"ab","sites":[
        {"ordinal":0,"semantic_id":"Lane.receive/1","kind":"actor_receive","symbol":"Lane.receive","file":"lane.atto","line":1,"fields":[]},
        {"ordinal":1,"semantic_id":"price/1/site/1","kind":"statement","symbol":"price","file":"lane.atto","line":5,"fields":[{"name":"n","ty":"int"}]},
        {"ordinal":2,"semantic_id":"price/1/site/2","kind":"statement","symbol":"price","file":"lane.atto","line":6,"fields":[{"name":"n","ty":"int"},{"name":"big","ty":"bool"}]}]}"#;
    let path = std::env::temp_dir().join(format!("adbg-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    std::env::set_var("ATTO_DEBUG", format!("unix:{}", path.display()));
    std::env::set_var("ATTO_DEBUG_BREAK", "1");
    std::env::remove_var("ATTO_DEBUG_INSTANCE");
    let image = Image { abi_version: 1, site_count: 3, armed: ARMED.as_ptr(), manifest: manifest.as_ptr(), manifest_len: manifest.len() as u64 };
    // Calls before the start, and with a wrong value count, must do nothing.
    unsafe { __atto_dbg_fire_v1(1, std::ptr::null(), 0, std::ptr::null()) };
    unsafe { __atto_dbg_start_v1((&raw const image).cast::<ImageV1>()) };
    unsafe { __atto_dbg_fire_v1(1, std::ptr::null(), 0, std::ptr::null()) };
    unsafe { __atto_dbg_fire_v1(99, std::ptr::null(), 0, std::ptr::null()) };
    let thread = std::thread::spawn(guest);

    let mut socket = UnixStream::connect(&path).unwrap();
    let mut id = 0;
    let mut ask = |body: Request| -> Reply {
        id += 1;
        write_frame(&mut socket, &Envelope { id, body }).unwrap();
        read_frame::<_, Envelope<Reply>>(&mut socket).unwrap().unwrap().body
    };
    let Reply::Hello { build, .. } = ask(Request::Hello { version: ADP_VERSION, client: "t".into(), token: None, session_secs: 60, observer: false }) else { panic!() };
    assert_eq!((build.pid, build.compiler.as_str()), (std::process::id(), "test@1"));
    assert_eq!(build.instance, format!("lane-{}", std::process::id()));

    let mut patch = PatchSpec::new(vec![SiteSelector::parse("lane.atto:6").unwrap()], Action::Break { hold_ms: 30_000 });
    patch.when = Some("big && n >= 5".into());
    assert!(matches!(ask(Request::Apply { patch }), Reply::Applied { .. }));
    assert_eq!(ARMED.iter().map(|b| b.load(Relaxed)).collect::<Vec<_>>(), [0, 0, 1], "only the chosen line is armed");

    let Reply::Stops { stops } = ask(Request::Stops { after_id: 0, wait_ms: 10_000 }) else { panic!() };
    let stop = &stops[0];
    assert!(stop.fields["n"].as_i64().unwrap() >= 5);
    assert_eq!((&stop.fields["big"], &stop.ctx["actor"]), (&true.into(), &"Lane".into()));
    assert_eq!(stop.stack.iter().map(|f| f.symbol.as_str()).collect::<Vec<_>>(), ["price", "Lane.receive"]);

    assert!(matches!(ask(Request::Detach), Reply::Detached { .. }));
    STOP.store(true, Relaxed);
    thread.join().unwrap();
    assert!(ARMED.iter().all(|b| b.load(Relaxed) == 0));
    std::fs::remove_file(path).unwrap();
}
