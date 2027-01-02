//! Finding debuggable processes of the same user.
//!
//! `ATTO_DEBUG=auto` listens on `<dir>/<pid>.sock` in a directory only this
//! user can open, so a debugger can attach to a running process by pid.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// `ATTO_DEBUG_DIR`, or a per-user place for sockets.
pub fn directory() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("ATTO_DEBUG_DIR") { return dir; }
    if let Some(dir) = var("XDG_RUNTIME_DIR") { return dir.join("atto-debug"); }
    // /tmp is shared, so the name carries the uid. HOME may be unset, or another user's under sudo.
    let temp = std::env::temp_dir();
    let uid = own_uid(&temp).map_or_else(|_| "unknown".into(), |uid| uid.to_string());
    temp.join(format!("atto-debug-{uid}"))
}

/// This user's id: the owner of a file created in `dir`.
fn own_uid(dir: &Path) -> io::Result<u32> {
    // Several threads may ask at once, so every call has its own file.
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let probe = dir.join(format!(".atto-debug-owner-{}-{}", std::process::id(), CALLS.fetch_add(1, Relaxed)));
    let _ = std::fs::remove_file(&probe);
    let uid = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&probe)?.metadata()?.uid();
    let _ = std::fs::remove_file(&probe);
    Ok(uid)
}

/// Refuse a directory that another user could have prepared or can read.
fn check_private(dir: &Path) -> io::Result<()> {
    let refuse = |why: &str| Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} {why}", dir.display())));
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() { return refuse("is not a directory"); }
    if meta.permissions().mode() & 0o077 != 0 { return refuse("must be readable by its owner only (chmod 700)"); }
    if own_uid(dir)? != meta.uid() { return refuse("belongs to another user"); }
    Ok(())
}

/// The socket path for this process, in a directory checked to be private.
pub fn own_socket() -> io::Result<PathBuf> {
    let dir = directory();
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => check_private(&dir)?,
    }
    let path = dir.join(format!("{}.sock", std::process::id()));
    // Our pid is ours alone, so a socket with this name was left by a dead process.
    remove_if_dead(&path);
    Ok(path)
}

fn remove_if_dead(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    let socket = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket());
    let dead = socket && matches!(UnixStream::connect(path), Err(e) if e.kind() == io::ErrorKind::ConnectionRefused);
    if dead { let _ = std::fs::remove_file(path); }
    dead
}

pub fn socket_of(pid: u32) -> io::Result<PathBuf> {
    let dir = directory();
    check_private(&dir)?;
    let path = dir.join(format!("{pid}.sock"));
    if !path.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("process {pid} is not listening for a debugger (start it with ATTO_DEBUG=auto)")));
    }
    Ok(path)
}

/// Pids with a live socket. Sockets of dead processes are removed.
pub fn running() -> io::Result<Vec<u32>> {
    let dir = directory();
    if !dir.exists() { return Ok(Vec::new()); }
    check_private(&dir)?;
    let mut pids: Vec<u32> = std::fs::read_dir(&dir)?.flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".sock")?.parse().ok())
        .filter(|pid| !remove_if_dead(&dir.join(format!("{pid}.sock")))).collect();
    pids.sort_unstable();
    Ok(pids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_threads_may_check_a_directory_at_once() {
        let dir = std::env::temp_dir().join(format!("atto-debug-private-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        std::thread::scope(|s| for _ in 0..8 { s.spawn(|| for _ in 0..50 { check_private(&dir).unwrap(); }); });
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
