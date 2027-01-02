//! Debugger-side ADP client.

use atto_debug_proto::{read_frame, write_frame, BuildIdentity, Envelope, Reply, Request, ADP_VERSION};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub struct Client {
    r: BufReader<Box<dyn Read + Send>>,
    w: BufWriter<Box<dyn Write + Send>>,
    next: u64,
    pub target: String,
    pub build: BuildIdentity,
    pub session: String,
}

/// `pid:N` names the private socket of a running process.
fn resolve_pid(target: &str) -> Result<Option<String>, String> {
    let Some(pid) = target.strip_prefix("pid:") else { return Ok(None) };
    #[cfg(unix)]
    {
        let pid = pid.parse().map_err(|_| format!("`{target}` is not a process id"))?;
        let path = atto_debug_agent::discovery::socket_of(pid).map_err(|e| e.to_string())?;
        Ok(Some(format!("unix:{}", path.display())))
    }
    #[cfg(not(unix))]
    { let _ = pid; Err("pid: targets need unix sockets".into()) }
}

impl Client {
    /// `tcp:HOST:PORT`, `HOST:PORT`, `unix:PATH`, or `pid:N` for a process started with `ATTO_DEBUG=auto`.
    pub fn connect(target: &str, token: Option<&str>) -> Result<Self, String> { Self::open(target, token, false) }

    /// Watch a process that another debugger may control. An observer changes nothing, but it can resume held threads.
    pub fn observe(target: &str, token: Option<&str>) -> Result<Self, String> { Self::open(target, token, true) }

    fn open(target: &str, token: Option<&str>, observer: bool) -> Result<Self, String> {
        let resolved = resolve_pid(target)?;
        let target = resolved.as_deref().unwrap_or(target);
        let (r, w): (Box<dyn Read + Send>, Box<dyn Write + Send>) = if let Some(p) = target.strip_prefix("unix:") {
            #[cfg(unix)]
            {
                let s = std::os::unix::net::UnixStream::connect(p).map_err(|e| format!("{target}: {e}"))?;
                // A suspended process accepts the connection but never answers.
                let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
                (Box::new(s.try_clone().map_err(|e| e.to_string())?), Box::new(s))
            }
            #[cfg(not(unix))]
            { let _ = p; return Err("unix sockets unsupported on this platform".into()); }
        } else {
            let addr = target.strip_prefix("tcp:").unwrap_or(target);
            let s = TcpStream::connect(addr).map_err(|e| format!("{target}: {e}"))?;
            let _ = s.set_nodelay(true);
            let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
            (Box::new(s.try_clone().map_err(|e| e.to_string())?), Box::new(s))
        };
        Self::handshake(target.into(), r, w, token, observer)
    }

    /// Attach over an already-open pair of pipes/sockets (launch and stdio modes).
    pub fn from_parts(target: String, r: Box<dyn Read + Send>, w: Box<dyn Write + Send>, token: Option<&str>) -> Result<Self, String> {
        Self::handshake(target, r, w, token, false)
    }

    fn handshake(target: String, r: Box<dyn Read + Send>, w: Box<dyn Write + Send>, token: Option<&str>, observer: bool) -> Result<Self, String> {
        let mut c = Self { r: BufReader::new(r), w: BufWriter::new(w), next: 1, target, build: Default::default(), session: String::new() };
        let hello = Request::Hello { version: ADP_VERSION, client: format!("atto-debug/{}", env!("CARGO_PKG_VERSION")), token: token.map(Into::into), session_secs: 120, observer };
        match c.call(hello)? {
            Reply::Hello { build, session, .. } => { c.build = build; c.session = session; Ok(c) }
            Reply::Error { message } => Err(format!("{}: {message}", c.target)),
            other => Err(format!("{}: unexpected hello reply {other:?}", c.target)),
        }
    }

    pub fn call(&mut self, req: Request) -> Result<Reply, String> {
        let id = self.next;
        self.next += 1;
        write_frame(&mut self.w, &Envelope { id, body: req }).map_err(|e| format!("{}: {e}", self.target))?;
        let reply: Option<Envelope<Reply>> = read_frame(&mut self.r).map_err(|e: io::Error| format!("{}: {e}", self.target))?;
        match reply {
            Some(env) if env.id == id => Ok(env.body),
            Some(env) => Err(format!("{}: reply id {} for request {id}", self.target, env.id)),
            None => Err(format!("{}: connection closed", self.target)),
        }
    }

    /// Call and convert `Reply::Error` into `Err`.
    pub fn ok(&mut self, req: Request) -> Result<Reply, String> {
        match self.call(req)? {
            Reply::Error { message } => Err(message),
            r => Ok(r),
        }
    }
}
