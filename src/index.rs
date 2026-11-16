//! Session index with an on-disk cache.
//!
//! The cache (`~/.cache/ccs/index.bin`) stores one entry per session file, keyed by
//! (path, mtime, size). Only files that changed since the last run are re-parsed.
//! It holds lower-cased conversation text, so it is as sensitive as the session logs
//! themselves: the directory is created `0700` and the file `0600`.

use crate::model::SessionMeta;
use crate::parse::parse_meta;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Bump when `SessionMeta` or the parsing rules change; old caches are then discarded.
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Entry {
    mtime: u128,
    size: u64,
    meta: SessionMeta,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    root: PathBuf,
    entries: Vec<Entry>,
}

pub fn default_cache_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CACHE_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".cache"),
    };
    Some(base.join("ccs").join("index.bin"))
}

fn read_cache(cache: &Path, root: &Path) -> Vec<Entry> {
    let Ok(bytes) = std::fs::read(cache) else {
        return Vec::new();
    };
    match postcard::from_bytes::<CacheFile>(&bytes) {
        Ok(c) if c.version == VERSION && c.root == root => c.entries,
        _ => Vec::new(),
    }
}

fn write_cache(cache: &Path, root: &Path, entries: Vec<Entry>) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let file = CacheFile { version: VERSION, root: root.to_path_buf(), entries };
    let Ok(bytes) = postcard::to_stdvec(&file) else {
        return;
    };
    let Some(dir) = cache.parent() else { return };
    if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).is_err() {
        return;
    }
    // Write to a temp file and rename so a concurrent reader never sees a partial cache.
    let tmp = dir.join(format!(".index.bin.{}.tmp", std::process::id()));
    let ok = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
        .is_ok();
    if !ok || std::fs::rename(&tmp, cache).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn sorted(mut v: Vec<SessionMeta>) -> Vec<SessionMeta> {
    v.sort_by_key(|s| std::cmp::Reverse(s.last_ts));
    v
}

/// Sessions straight from the cache, without touching the session files.
/// May be slightly stale; call [`refresh`] to bring it up to date.
pub fn cached(root: &Path, cache: Option<&Path>) -> Vec<SessionMeta> {
    let Some(cache) = cache else { return Vec::new() };
    sorted(read_cache(cache, root).into_iter().map(|e| e.meta).collect())
}

/// `<root>/<project>/<session>.jsonl` (depth 2 only; `memory/` and
/// `<session>/subagents/` are naturally excluded) with mtime and size.
fn scan(root: &Path) -> Vec<(PathBuf, u128, u64)> {
    let mut files = Vec::new();
    let Ok(projects) = std::fs::read_dir(root) else {
        return files;
    };
    for dir in projects.flatten() {
        if !dir.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            if !md.is_file() {
                continue;
            }
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            files.push((p, mtime, md.len()));
        }
    }
    files
}

/// Brings the cache up to date and returns all sessions, newest first, together with
/// the number of files that had to be (re-)parsed.
pub fn refresh(root: &Path, cache: Option<&Path>) -> (Vec<SessionMeta>, usize) {
    let mut old: HashMap<PathBuf, Entry> = cache
        .map(|c| read_cache(c, root))
        .unwrap_or_default()
        .into_iter()
        .map(|e| (e.meta.path.clone(), e))
        .collect();
    let files = scan(root);
    let before = old.len();

    let mut entries: Vec<Entry> = Vec::with_capacity(files.len());
    let mut todo: Vec<(PathBuf, u128, u64)> = Vec::new();
    for (path, mtime, size) in files {
        match old.remove(&path) {
            Some(e) if e.mtime == mtime && e.size == size => entries.push(e),
            _ => todo.push((path, mtime, size)),
        }
    }
    let parsed = todo.len();
    let removed = old.len(); // files that disappeared
    let fresh: Vec<Entry> = todo
        .into_par_iter()
        .filter_map(|(path, mtime, size)| parse_meta(&path).map(|meta| Entry { mtime, size, meta }))
        .collect();
    entries.extend(fresh);

    let sessions = sorted(entries.iter().map(|e| e.meta.clone()).collect());
    if let Some(cache) = cache
        && (parsed > 0 || removed > 0 || before == 0)
    {
        write_cache(cache, root, entries);
    }
    (sessions, parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn line(id: &str, text: &str, ts: &str) -> String {
        format!(
            r#"{{"type":"user","timestamp":"{ts}","cwd":"/w/p","sessionId":"{id}","message":{{"content":"{text}"}}}}"#
        ) + "\n"
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ccs-idx-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn incremental_refresh() {
        let base = tmp("inc");
        let root = base.join("projects");
        fs::create_dir_all(root.join("-w-p")).unwrap();
        fs::create_dir_all(root.join("memory")).unwrap(); // no sessions here
        let cache = base.join("cache").join("index.bin");
        let a = root.join("-w-p").join("a.jsonl");
        let b = root.join("-w-p").join("b.jsonl");
        fs::write(&a, line("a", "first", "2026-01-01T00:00:00Z")).unwrap();
        fs::write(&b, line("b", "second", "2026-01-02T00:00:00Z")).unwrap();

        let (s, parsed) = refresh(&root, Some(&cache));
        assert_eq!((s.len(), parsed), (2, 2));
        assert_eq!(s[0].id, "b", "newest first");

        // unchanged -> everything comes from the cache
        let (s, parsed) = refresh(&root, Some(&cache));
        assert_eq!((s.len(), parsed), (2, 0));
        assert!(s[0].search_text.contains("second"), "search text survives the cache");
        assert_eq!(cached(&root, Some(&cache)).len(), 2);

        // grow one file -> only that one is re-parsed
        let mut grown = fs::read_to_string(&a).unwrap();
        grown.push_str(&line("a", "third message", "2026-01-03T00:00:00Z"));
        fs::write(&a, grown).unwrap();
        let (s, parsed) = refresh(&root, Some(&cache));
        assert_eq!((s.len(), parsed), (2, 1));
        assert_eq!(s[0].id, "a");
        assert_eq!(s[0].prompt_count, 2);

        // delete -> disappears and the cache is rewritten
        fs::remove_file(&b).unwrap();
        let (s, _) = refresh(&root, Some(&cache));
        assert_eq!(s.len(), 1);
        assert_eq!(cached(&root, Some(&cache)).len(), 1);
    }

    #[test]
    fn bad_or_foreign_cache_is_ignored() {
        let base = tmp("bad");
        let root = base.join("projects");
        fs::create_dir_all(root.join("-w-p")).unwrap();
        fs::write(root.join("-w-p").join("a.jsonl"), line("a", "x", "2026-01-01T00:00:00Z")).unwrap();
        let cache = base.join("index.bin");
        fs::write(&cache, b"garbage").unwrap();
        let (s, parsed) = refresh(&root, Some(&cache));
        assert_eq!((s.len(), parsed), (1, 1));
        // a cache written for another root must not leak into this one
        assert!(cached(&base.join("elsewhere"), Some(&cache)).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn cache_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = tmp("perm");
        let root = base.join("projects");
        fs::create_dir_all(root.join("-w-p")).unwrap();
        fs::write(root.join("-w-p").join("a.jsonl"), line("a", "x", "2026-01-01T00:00:00Z")).unwrap();
        let cache = base.join("c").join("index.bin");
        refresh(&root, Some(&cache));
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&cache), 0o600);
        assert_eq!(mode(cache.parent().unwrap()), 0o700);
    }
}
