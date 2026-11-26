//! Generic, config-driven session discovery and transcript text extraction.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};
use serde_json::Value;

use crate::artifacts::extract::{
    collect_from_texts, texts_from_json_or_jsonl, texts_from_jsonl,
};
use crate::artifacts::types::ArtifactsResult;
use crate::platform::home_dir;
use crate::resume::cwd_path_candidates;
use crate::resume::SessionEntry;

use super::spec::{IdSource, SessionKind, SessionsSpec, TimeSource};

pub fn expand_roots(root: &str, cwd: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let home = home.map(Path::to_path_buf).unwrap_or_else(home_dir);
    let home_s = home.to_string_lossy().to_string();
    let mut out = Vec::new();
    for candidate in cwd_path_candidates(cwd) {
        let mut hasher = Md5::new();
        hasher.update(candidate.as_bytes());
        let hash = format!("{:x}", hasher.finalize());
        let slug: String = candidate
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let project = Path::new(&candidate)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("home")
            .to_string();

        let expanded = root
            .replace("{home}", &home_s)
            .replace("{cwd}", &candidate)
            .replace("{cwdHash}", &hash)
            .replace("{cwdSlug}", &slug)
            .replace("{project}", &project);
        let expanded = if let Some(rest) = expanded.strip_prefix("~/") {
            home.join(rest).to_string_lossy().to_string()
        } else {
            expanded
        };
        let path = PathBuf::from(expanded);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

pub fn list_sessions(spec: &SessionsSpec, cwd: &str, home: Option<&Path>) -> Vec<SessionEntry> {
    let mut by_id: HashMap<String, f64> = HashMap::new();
    for root in expand_roots(&spec.root, cwd, home) {
        collect_sessions(&root, spec, &mut by_id);
    }
    let mut out: Vec<SessionEntry> = by_id
        .into_iter()
        .map(|(id, mtime_ms)| SessionEntry { id, mtime_ms })
        .collect();
    out.sort_by(|a, b| b.mtime_ms.partial_cmp(&a.mtime_ms).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn collect_sessions(root: &Path, spec: &SessionsSpec, out: &mut HashMap<String, f64>) {
    if root.is_file() {
        if let Some((id, mtime)) = session_from_entry(root, spec) {
            insert_newer(out, id, mtime);
        }
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() && !path.is_file() {
            continue;
        }
        if let Some((id, mtime)) = session_from_entry(&path, spec) {
            insert_newer(out, id, mtime);
        }
    }
}

fn insert_newer(out: &mut HashMap<String, f64>, id: String, mtime: f64) {
    if id.is_empty() {
        return;
    }
    out.entry(id)
        .and_modify(|value| {
            if mtime > *value {
                *value = mtime;
            }
        })
        .or_insert(mtime);
}

fn session_from_entry(path: &Path, spec: &SessionsSpec) -> Option<(String, f64)> {
    let is_dir = path.is_dir();
    let data_file = if is_dir {
        find_data_file(path, spec)?
    } else {
        path.to_path_buf()
    };
    let id = match &spec.id {
        IdSource::FilenameStem => {
            if is_dir {
                dir_name(path)
            } else {
                data_file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string()
            }
        }
        IdSource::Filename => data_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string(),
        IdSource::DirName => {
            if is_dir {
                dir_name(path)
            } else {
                path.parent().map(dir_name).unwrap_or_default()
            }
        }
        IdSource::JsonField(field) => json_field_id(&data_file, field).unwrap_or_default(),
        IdSource::None => return None,
    };
    if id.trim().is_empty() {
        return None;
    }
    let mtime = match spec.time {
        TimeSource::Now => now_ms(),
        TimeSource::Mtime => file_mtime_ms(&data_file)
            .or_else(|| file_mtime_ms(path))
            .unwrap_or(0.0),
    };
    Some((id, mtime))
}

fn find_data_file(dir: &Path, spec: &SessionsSpec) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut fallback: Option<PathBuf> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(ext) = &spec.file_ext {
            let ext = ext.to_ascii_lowercase();
            if name.ends_with(&ext) {
                return Some(path);
            }
        }
        let matches_kind = match spec.kind {
            SessionKind::Jsonl => name.ends_with(".jsonl"),
            SessionKind::Json => name.ends_with(".json") || name.ends_with(".jsonl"),
            SessionKind::Text => {
                name.ends_with(".md") || name.ends_with(".txt") || name.ends_with(".log")
            }
        };
        if matches_kind && fallback.is_none() {
            fallback = Some(path);
        }
    }
    fallback
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

fn file_mtime_ms(path: &Path) -> Option<f64> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn json_field_id(path: &Path, field: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let found = json_path(&value, field)?;
    found.as_str().map(|s| s.to_string())
}

fn json_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        current = current.get(part)?;
    }
    Some(current)
}

pub fn texts_for_session(
    spec: &SessionsSpec,
    cwd: &str,
    home: Option<&Path>,
    session_id: &str,
) -> Vec<(u64, String)> {
    let wanted = session_id.trim();
    if wanted.is_empty() {
        return Vec::new();
    }
    for root in expand_roots(&spec.root, cwd, home) {
        if root.is_file() {
            if id_matches(&root, spec, wanted) {
                return read_texts(&root, spec);
            }
            continue;
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some((id, _)) = session_from_entry(&path, spec) else {
                continue;
            };
            if id != wanted {
                continue;
            }
            let file = if path.is_dir() {
                find_data_file(&path, spec)
            } else {
                Some(path)
            };
            if let Some(file) = file {
                return read_texts(&file, spec);
            }
        }
    }
    Vec::new()
}

fn id_matches(path: &Path, spec: &SessionsSpec, wanted: &str) -> bool {
    session_from_entry(path, spec)
        .map(|(id, _)| id == wanted)
        .unwrap_or(false)
}

fn read_texts(file: &Path, spec: &SessionsSpec) -> Vec<(u64, String)> {
    match spec.kind {
        SessionKind::Jsonl => {
            if let Some(path) = &spec.text_path {
                texts_from_jsonl_path_field(file, path)
            } else {
                texts_from_jsonl(file)
            }
        }
        SessionKind::Json => {
            if let Some(path) = &spec.text_path {
                texts_from_json_field(file, path)
            } else {
                texts_from_json_or_jsonl(file)
            }
        }
        SessionKind::Text => fs::read_to_string(file)
            .map(|text| vec![(0, text)])
            .unwrap_or_default(),
    }
}

fn texts_from_jsonl_path_field(path: &Path, field: &str) -> Vec<(u64, String)> {
    use std::io::{BufRead, BufReader};
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(found) = json_path(&value, field) else {
            continue;
        };
        let mut parts = Vec::new();
        collect_strings(found, &mut parts);
        if !parts.is_empty() {
            out.push((index as u64, parts.join("\n")));
        }
    }
    out
}

fn texts_from_json_field(path: &Path, field: &str) -> Vec<(u64, String)> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(found) = json_path(&value, field) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    collect_strings(found, &mut parts);
    if parts.is_empty() {
        Vec::new()
    } else {
        vec![(0, parts.join("\n"))]
    }
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) if !s.is_empty() => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

pub fn artifacts_for_session(
    spec: &SessionsSpec,
    cwd: &str,
    home: Option<&Path>,
    session_id: &str,
    since_seq: Option<u64>,
) -> ArtifactsResult {
    let texts = texts_for_session(spec, cwd, home, session_id);
    let texts = match since_seq {
        Some(since) => texts
            .into_iter()
            .filter(|(seq, _)| *seq > since)
            .collect(),
        None => texts,
    };
    collect_from_texts(&texts, cwd)
}

pub fn session_seq_cursor(spec: &SessionsSpec, cwd: &str, home: Option<&Path>, session_id: &str) -> u64 {
    texts_for_session(spec, cwd, home, session_id)
        .iter()
        .map(|(seq, _)| *seq)
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CustomTool;

    fn tmp(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("sema-spec-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn spec(root: &str) -> SessionsSpec {
        SessionsSpec {
            kind: SessionKind::Jsonl,
            root: root.into(),
            id: IdSource::FilenameStem,
            time: TimeSource::Mtime,
            text_path: None,
            file_ext: None,
        }
    }

    #[test]
    fn lists_and_reads_jsonl_sessions() {
        let dir = tmp("jsonl");
        let home = dir.join("home");
        let cwd = dir.join("proj");
        fs::create_dir_all(&cwd).unwrap();
        let root = dir.join("sessions");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("s1.jsonl"),
            "{\"text\":\"see https://example.com/a\"}\n",
        )
        .unwrap();
        let sessions = spec(root.to_str().unwrap());
        let listed = list_sessions(&sessions, cwd.to_str().unwrap(), Some(&home));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "s1");
        let artifacts = artifacts_for_session(
            &sessions,
            cwd.to_str().unwrap(),
            Some(&home),
            "s1",
            None,
        );
        assert_eq!(artifacts.links.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expands_cwd_hash_roots() {
        let dir = tmp("hash");
        let home = dir.join("home");
        let cwd = dir.join("proj");
        fs::create_dir_all(&cwd).unwrap();
        let root = "{home}/s/{cwdHash}".to_string();
        let paths = expand_roots(&root, cwd.to_str().unwrap(), Some(&home));
        assert!(!paths.is_empty());
        assert!(paths
            .iter()
            .all(|path| path.to_string_lossy().contains("/s/")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_tool_derives_capabilities() {
        let custom = CustomTool {
            id: "x".into(),
            label: "X".into(),
            command: "x".into(),
            continue_args: vec!["--continue".into()],
            ..Default::default()
        };
        let spec = custom.to_spec();
        assert!(spec.capabilities.resume);
    }
}
