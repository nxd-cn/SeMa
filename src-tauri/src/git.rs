//! Read-only git branch for pane footer (Windows / macOS).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::spawn::resolve_command;

pub const BRANCH_FALLBACK: &str = "~";

/// How long a resolved branch name is reused. The footer polls every 8s and
/// several panes often share one `cwd`, so without this each poll shells out to
/// `which`/`where` + `git` per pane (2 processes × N panes × every 8s).
///
/// Kept short: an external `git checkout` should still show up quickly, and
/// [`BRANCH_POLL_MS`] in `src/components/Pane.tsx` is 8s.
const BRANCH_TTL: Duration = Duration::from_secs(5);

/// Upper bound so a long-running app that visits many repos cannot grow the
/// map without limit. Entries are cheap, but the cap also keeps lookups snappy.
const BRANCH_CACHE_MAX: usize = 128;

struct BranchCacheEntry {
    name: String,
    at: Instant,
}

fn branch_cache() -> &'static Mutex<HashMap<String, BranchCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, BranchCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `git` path resolved once per process.
///
/// `resolve_command` spawns `where`/`which`; the git location cannot change
/// while the app runs, so caching it removes one child process per call. A
/// `None` result is cached too — a machine without git should not retry forever.
fn git_path() -> Option<&'static str> {
    static GIT: OnceLock<Option<String>> = OnceLock::new();
    GIT.get_or_init(|| resolve_command("git")).as_deref()
}

/// Drop every cached branch name. Called when the frontend reports a change it
/// made itself (nothing today) or from tests; exposed for future invalidation.
#[cfg_attr(not(test), allow(dead_code))]
pub fn invalidate_branch_cache() {
    branch_cache().lock().clear();
}

/// Normalize `git rev-parse --abbrev-ref HEAD` stdout for display.
pub fn normalize_branch_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() {
        return None;
    }
    // Detached HEAD is not a branch name; caller may substitute short SHA.
    if name == "HEAD" {
        return None;
    }
    Some(name.to_string())
}

fn run_git(git_path: &str, args: &[String]) -> Option<std::process::Output> {
    #[cfg(windows)]
    {
        use crate::spawn::CREATE_NO_WINDOW;
        use std::os::windows::process::CommandExt;
        let lower = git_path.to_ascii_lowercase();
        let mut cmd = if lower.ends_with(".cmd") || lower.ends_with(".bat") {
            // CreateProcess cannot run .cmd/.bat directly; use cmd.exe like spawn.rs.
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            let mut parts = Vec::with_capacity(1 + args.len());
            parts.push(git_path.to_string());
            parts.extend(args.iter().cloned());
            let cmdline = parts
                .iter()
                .map(|a| {
                    if a.is_empty() {
                        "\"\"".to_string()
                    } else if a.chars().any(|c| c.is_whitespace() || c == '"') {
                        format!("\"{}\"", a.replace('"', "\"\""))
                    } else {
                        a.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let mut c = Command::new(comspec);
            c.args(["/d", "/s", "/c", &cmdline]);
            c
        } else {
            let mut c = Command::new(git_path);
            c.args(args);
            c
        };
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.output().ok()
    }
    #[cfg(not(windows))]
    {
        Command::new(git_path).args(args).output().ok()
    }
}

fn git_stdout(git_path: &str, cwd: &str, git_args: &[&str]) -> Option<String> {
    let mut args = Vec::with_capacity(2 + git_args.len());
    args.push("-C".to_string());
    args.push(cwd.to_string());
    args.extend(git_args.iter().map(|s| (*s).to_string()));
    let out = run_git(git_path, &args)?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn current_branch_inner(cwd: &str) -> String {
    let path = Path::new(cwd);
    if cwd.trim().is_empty() || !path.is_dir() {
        return BRANCH_FALLBACK.to_string();
    }

    // Several panes usually share one repo; reuse a recent answer.
    let key = cwd.to_string();
    if let Some(hit) = branch_cache().lock().get(&key) {
        if hit.at.elapsed() < BRANCH_TTL {
            return hit.name.clone();
        }
    }

    let name = query_branch(cwd);
    {
        let mut cache = branch_cache().lock();
        if cache.len() >= BRANCH_CACHE_MAX && !cache.contains_key(&key) {
            cache.clear();
        }
        cache.insert(
            key,
            BranchCacheEntry {
                name: name.clone(),
                at: Instant::now(),
            },
        );
    }
    name
}

/// Uncached git query for one `cwd`.
fn query_branch(cwd: &str) -> String {
    // No git / broken PATH / where|which failed → never error out to the UI.
    let Some(git) = git_path() else {
        return BRANCH_FALLBACK.to_string();
    };

    if let Some(raw) = git_stdout(git, cwd, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        if let Some(name) = normalize_branch_name(&raw) {
            return name;
        }
        // Detached HEAD: show short SHA instead of littering the footer with HEAD.
        if let Some(sha) = git_stdout(git, cwd, &["rev-parse", "--short", "HEAD"]) {
            return sha;
        }
    }
    BRANCH_FALLBACK.to_string()
}

/// Current branch for `cwd`, or [`BRANCH_FALLBACK`] when unavailable.
///
/// Never panics: missing git, failed spawn, non-repo, timeout callers, etc.
/// all surface as `~`. Uses `where`/`which` via [`resolve_command`] on both
/// Windows and macOS.
pub fn current_branch(cwd: &str) -> String {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| current_branch_inner(cwd)))
        .unwrap_or_else(|_| BRANCH_FALLBACK.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_branch() {
        assert_eq!(normalize_branch_name("  main\n"), Some("main".to_string()));
        assert_eq!(
            normalize_branch_name("feature/foo"),
            Some("feature/foo".to_string())
        );
    }

    #[test]
    fn normalize_rejects_empty_and_detached() {
        assert_eq!(normalize_branch_name(""), None);
        assert_eq!(normalize_branch_name("   "), None);
        assert_eq!(normalize_branch_name("HEAD"), None);
        assert_eq!(normalize_branch_name(" HEAD "), None);
    }

    #[test]
    fn missing_dir_is_fallback() {
        assert_eq!(current_branch(""), BRANCH_FALLBACK);
        assert_eq!(
            current_branch("/path/that/does/not/exist-sema-git"),
            BRANCH_FALLBACK
        );
    }

    // The branch cache is process-global, so these tests must not run in
    // parallel with each other (they would see each other's seeded entries).
    // `serial` keeps them ordered without extra dependencies.
    fn with_clean_cache<T>(f: impl FnOnce() -> T) -> T {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::invalidate_branch_cache();
        let out = f();
        super::invalidate_branch_cache();
        out
    }

    #[test]
    fn cache_returns_the_stored_name_within_ttl() {
        with_clean_cache(|| {
            // Seed the cache directly so the test never shells out to git:
            // relying on a real repo would fail on machines without git.
            let cwd = std::env::current_dir().unwrap();
            let cwd_str = cwd.to_string_lossy().to_string();
            super::branch_cache().lock().insert(
                cwd_str.clone(),
                super::BranchCacheEntry {
                    name: "feature/cached".into(),
                    at: std::time::Instant::now(),
                },
            );
            assert_eq!(current_branch(&cwd_str), "feature/cached");
        });
    }

    #[test]
    fn expired_cache_entry_is_ignored() {
        with_clean_cache(|| {
            let cwd = std::env::current_dir().unwrap();
            let cwd_str = cwd.to_string_lossy().to_string();
            super::branch_cache().lock().insert(
                cwd_str.clone(),
                super::BranchCacheEntry {
                    name: "stale/name".into(),
                    at: std::time::Instant::now()
                        .checked_sub(super::BRANCH_TTL + std::time::Duration::from_secs(1))
                        .expect("instant arithmetic"),
                },
            );
            // Must not reuse the stale name.
            assert_ne!(current_branch(&cwd_str), "stale/name");
        });
    }

    #[test]
    fn cache_is_bounded() {
        with_clean_cache(|| {
            for i in 0..super::BRANCH_CACHE_MAX {
                super::branch_cache().lock().insert(
                    format!("/repo/{i}"),
                    super::BranchCacheEntry {
                        name: "main".into(),
                        at: std::time::Instant::now(),
                    },
                );
            }
            assert_eq!(
                super::branch_cache().lock().len(),
                super::BRANCH_CACHE_MAX
            );
            // One more distinct cwd must not grow the map past the cap.
            let cwd = std::env::current_dir().unwrap();
            current_branch(&cwd.to_string_lossy());
            assert!(
                super::branch_cache().lock().len() <= super::BRANCH_CACHE_MAX,
                "cache exceeded its cap"
            );
        });
    }
}
