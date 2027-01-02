//! Source text for the files an attached build was compiled from.
//!
//! The file names come from the debugged process, so they are not trusted:
//! only Atto sources are read, and the answer says whether the text on this
//! machine is byte for byte what the build was compiled from.

use crate::fleet::Fleet;
use atto_debug_proto::{Reply, Request, SiteDecl, SiteKind, SourceFile};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 2 << 20;
/// The most the agent sends in one reply.
const MAX_SITES: usize = 5_000;

/// The site table, and whether it is complete.
pub fn sites(fleet: &mut Fleet, instance: Option<&str>) -> Result<(Vec<SiteDecl>, Vec<SourceFile>, bool), String> {
    match fleet.one(instance, Request::Sites { filter: None, limit: MAX_SITES })?.1 {
        Reply::Sites { sites, sources, total } => { let all = sites.len() == total; Ok((sites, sources, all)) },
        other => Err(format!("unexpected reply {other:?}")),
    }
}

fn is_source(path: &Path) -> bool { path.extension().is_some_and(|e| e == "atto" || e == "ores") }

/// The recorded path, or the same file below one of `roots`.
fn find(file: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let path = Path::new(file);
    if !is_source(path) { return Err(format!("`{file}` is not an Atto source file")); }
    let parts: Vec<_> = path.components().filter(|c| matches!(c, std::path::Component::Normal(_))).collect();
    // The longest matching tail wins: root/src/shop.atto before root/shop.atto.
    let under = |root: &PathBuf| (0..parts.len()).map(|i| root.join(parts[i..].iter().collect::<PathBuf>())).find(|p| p.is_file());
    roots.iter().find_map(under).or_else(|| Some(path.to_path_buf()).filter(|p| p.is_file()))
        .ok_or_else(|| format!("{file} is not on this machine (pass --source-root DIR)"))
}

fn read(file: &str, roots: &[PathBuf]) -> Result<(PathBuf, String), String> {
    let path = find(file, roots)?;
    // The name may be a link to another kind of file.
    let real = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
    if !is_source(&real) { return Err(format!("`{file}` links to a file that is not an Atto source file")); }
    let size = std::fs::metadata(&real).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if size > MAX_BYTES { return Err(format!("{} is larger than 2 MiB", path.display())); }
    let text = std::fs::read_to_string(&real).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, text))
}

/// Lines `from..=to` of `file`, marking the lines where a breakpoint can be set.
/// Without `file`, the build's only source file is used.
pub fn show(fleet: &mut Fleet, instance: Option<&str>, file: Option<&str>, from: u32, to: u32, roots: &[PathBuf]) -> Result<Value, String> {
    // Every build has its own site table; without a name, use the first reachable instance.
    let first = fleet.members.iter().find(|m| m.client.is_ok()).map(|m| m.instance().to_string());
    let instance = instance.map(str::to_string).or(first);
    let (sites, sources, complete) = sites(fleet, instance.as_deref())?;
    let mut names: Vec<&str> = sites.iter().map(|s| s.file.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    if let Some(f) = file { names.retain(|n| atto_debug_proto::site::names_file(f, n)); }
    let name = match names.as_slice() {
        [one] => (*one).to_string(),
        [] => return Err(format!("no file matching `{}` in this build", file.unwrap_or(""))),
        many => return Err(format!("name one file: {}", many.join(", "))),
    };
    let (path, text) = read(&name, roots)?;
    let digest: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let matches_build = sources.iter().find(|s| s.file == name).map(|s| s.sha256 == digest);
    let stops: BTreeSet<u32> = sites.iter().filter(|s| s.file == name && s.kind == SiteKind::Statement).map(|s| s.line).collect();
    let lines: Vec<Value> = text.lines().enumerate().map(|(i, t)| (i as u32 + 1, t)).filter(|(n, _)| (from..=to).contains(n))
        .map(|(n, t)| json!({"line": n, "text": t, "breakable": stops.contains(&n)})).collect();
    Ok(json!({"instance": instance, "file": name, "path": path.display().to_string(), "matches_build": matches_build,
        "site_list_complete": complete, "total_lines": text.lines().count(), "lines": lines}))
}

/// For the web console: the files of a build, and the text of one of them.
pub fn open(fleet: &mut Fleet, instance: Option<&str>, file: Option<&str>, roots: &[PathBuf]) -> Value {
    let files: Vec<String> = match sites(fleet, instance) {
        Ok((sites, _, _)) => sites.into_iter().filter(|s| s.kind == SiteKind::Statement).map(|s| s.file).collect::<BTreeSet<_>>().into_iter().collect(),
        Err(error) => return json!({"files": [], "error": error}),
    };
    let Some(file) = file.or(files.first().map(String::as_str)) else { return json!({"files": []}) };
    match show(fleet, instance, Some(file), 1, u32::MAX, roots) {
        Ok(source) => json!({"files": files, "source": source}),
        Err(error) => json!({"files": files, "error": error}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sources_below_a_root_and_refuses_other_files() {
        let dir = std::env::temp_dir().join(format!("atto-debug-source-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/shop.atto"), "one\n").unwrap();
        std::fs::write(dir.join("shop.atto"), "two\n").unwrap();
        std::fs::write(dir.join("secret.txt"), "no").unwrap();
        let roots = [dir.clone()];
        assert_eq!(read("/build/machine/src/shop.atto", &roots).unwrap().1, "one\n");
        assert_eq!(read("/build/machine/lib/shop.atto", &roots).unwrap().1, "two\n");
        assert!(read(dir.join("secret.txt").to_str().unwrap(), &roots).unwrap_err().contains("not an Atto source"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("secret.txt"), dir.join("link.atto")).unwrap();
            assert!(read(dir.join("link.atto").to_str().unwrap(), &[]).unwrap_err().contains("links to"));
        }
        assert!(read("/build/gone.atto", &roots).unwrap_err().contains("--source-root"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
