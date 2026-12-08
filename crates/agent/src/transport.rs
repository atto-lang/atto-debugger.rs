//! Attach transports. All carry identical ADP frames to `Agent::handle`.
//!
//! There is no default listener: an executable listens only when the operator
//! sets `ATTO_DEBUG` (or the host calls [`serve`]). Non-loopback TCP requires a
//! token; production deployments should additionally terminate mTLS in front
//! of the agent or use a Unix socket reachable only through their access layer.

use crate::Agent;
use atto_debug_proto::{read_frame, write_frame, Envelope, Reply, Request};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Endpoint {
    Off,
    /// Listen: `tcp:127.0.0.1:7420` (port 0 picks a free port).
    Tcp(String),
    /// Listen on a Unix socket: `unix:/run/app/debug.sock`.
    #[cfg(unix)]
    Unix(PathBuf),
    /// Speak ADP on stdin/stdout (host dedicates its stdio to the debugger).
    Stdio,
    /// Reverse attach: dial out to a waiting debugger (`atto-debug launch`).
    ConnectTcp(String),
    #[cfg(unix)]
    ConnectUnix(PathBuf),
}

impl Endpoint {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.is_empty() || s == "off" || s == "0" { return Ok(Self::Off); }
        if s == "stdio" { return Ok(Self::Stdio); }
        if let Some(a) = s.strip_prefix("connect:tcp:") { return Ok(Self::ConnectTcp(a.into())); }
        #[cfg(unix)]
        if let Some(p) = s.strip_prefix("connect:unix:") { return Ok(Self::ConnectUnix(p.into())); }
        if let Some(a) = s.strip_prefix("tcp:") { return Ok(Self::Tcp(a.into())); }
        #[cfg(unix)]
        if let Some(p) = s.strip_prefix("unix:") { return Ok(Self::Unix(p.into())); }
        Err(format!("unknown debug endpoint `{s}` (use tcp:HOST:PORT, unix:PATH, stdio, connect:tcp:HOST:PORT, connect:unix:PATH, off)"))
    }
}

/// What a started transport is reachable at.
#[derive(Clone, Debug)]
pub struct Serving { pub endpoint: String }

/// Start the transport named by `ATTO_DEBUG` (default: off). Reads the token
/// from `ATTO_DEBUG_TOKEN` only if the agent was not configured with one.
pub fn start_from_env(agent: &Arc<Agent>) -> io::Result<Option<Serving>> {
    let spec = std::env::var("ATTO_DEBUG").unwrap_or_default();
    let ep = Endpoint::parse(&spec).map_err(io::Error::other)?;
    if ep == Endpoint::Off { return Ok(None); }
    serve(agent, &ep).map(Some)
}

pub fn serve(agent: &Arc<Agent>, ep: &Endpoint) -> io::Result<Serving> {
    if agent.is_stripped() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "executable was built without debugger capability"));
    }
    match ep {
        Endpoint::Off => Err(io::Error::other("debug endpoint is off")),
        Endpoint::Tcp(addr) => {
            let l = TcpListener::bind(addr)?;
            let local = l.local_addr()?;
            if !local.ip().is_loopback() && agent.token().is_none() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing non-loopback debug listener without ATTO_DEBUG_TOKEN"));
            }
            agent.enable().map_err(io::Error::other)?;
            let a = agent.clone();
            spawn("atto-debug-tcp", move || {
                for s in l.incoming().flatten() {
                    let a = a.clone();
                    let _ = s.set_nodelay(true);
                    spawn("atto-debug-conn", move || { if let Ok(r) = s.try_clone() { handle_conn(&a, r, s) } });
                }
            });
            Ok(Serving { endpoint: format!("tcp:{local}") })
        }
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let l = bind_unix(path)?;
            agent.enable().map_err(io::Error::other)?;
            let a = agent.clone();
            spawn("atto-debug-unix", move || {
                for s in l.incoming().flatten() {
                    let a = a.clone();
                    spawn("atto-debug-conn", move || { if let Ok(r) = s.try_clone() { handle_conn(&a, r, s) } });
                }
            });
            Ok(Serving { endpoint: format!("unix:{}", path.display()) })
        }
        Endpoint::Stdio => {
            agent.enable().map_err(io::Error::other)?;
            let a = agent.clone();
            spawn("atto-debug-stdio", move || handle_conn(&a, io::stdin(), io::stdout()));
            Ok(Serving { endpoint: "stdio".into() })
        }
        Endpoint::ConnectTcp(addr) => {
            let target = addr.to_socket_addrs()?.next().ok_or_else(|| io::Error::other("unresolvable debugger address"))?;
            if !target.ip().is_loopback() && agent.token().is_none() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing non-loopback reverse attach without ATTO_DEBUG_TOKEN"));
            }
            let s = TcpStream::connect(target)?;
            agent.enable().map_err(io::Error::other)?;
            let a = agent.clone();
            spawn("atto-debug-reverse", move || { if let Ok(r) = s.try_clone() { handle_conn(&a, r, s) } });
            Ok(Serving { endpoint: format!("connect:tcp:{target}") })
        }
        #[cfg(unix)]
        Endpoint::ConnectUnix(path) => {
            let s = std::os::unix::net::UnixStream::connect(path)?;
            agent.enable().map_err(io::Error::other)?;
            let a = agent.clone();
            spawn("atto-debug-reverse", move || { if let Ok(r) = s.try_clone() { handle_conn(&a, r, s) } });
            Ok(Serving { endpoint: format!("connect:unix:{}", path.display()) })
        }
    }
}

#[cfg(unix)]
fn bind_unix(path: &std::path::Path) -> io::Result<std::os::unix::net::UnixListener> {
    // Never unlink an existing socket, regular file, or symlink implicitly.
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    restrict_socket(path)?;
    Ok(listener)
}

#[cfg(unix)]
fn restrict_socket(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).spawn(f);
}

/// Serve one connection until EOF; closing the connection detaches.
pub fn handle_conn<R: Read, W: Write>(agent: &Arc<Agent>, r: R, w: W) {
    let mut r = BufReader::new(r);
    let mut w = BufWriter::new(w);
    let mut session = None;
    loop {
        let req: Envelope<Request> = match read_frame(&mut r) {
            Ok(Some(req)) => req,
            Ok(None) => break,
            Err(e) => {
                let _ = write_frame(&mut w, &Envelope { id: 0, body: Reply::Error { message: format!("bad frame: {e}") } });
                break;
            }
        };
        let detach = matches!(req.body, Request::Detach);
        let reply = agent.handle(req.body, &mut session);
        if write_frame(&mut w, &Envelope { id: req.id, body: reply }).is_err() || detach { break; }
    }
    agent.close_session(&mut session);
}

#[cfg(all(test, unix))]
mod path_tests {
    use super::*;
    #[test]
    fn binding_does_not_unlink_existing_regular_file() {
        let path = std::env::temp_dir().join(format!("atto-debug-existing-{}", std::process::id()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        drop(file);
        std::fs::write(&path, b"preserve").unwrap();
        let result = bind_unix(&path);
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"preserve");
        std::fs::remove_file(&path).unwrap();
    }
}
