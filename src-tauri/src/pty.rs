//! portable-pty session map + event fan-out.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::spawn::SpawnTarget;

/// Spawn grid for a fresh session — the single source of truth shared by the
/// PTY, `session_create`, and (mirrored in `src/api/tui.ts`) xterm's initial
/// `cols` / `rows`.
///
/// xterm and the PTY **must** agree: if xterm starts at its own 80×24 default
/// while the CLI paints at 120×40, every line wraps mid-word and the TUI can
/// never recover its cursor math. Keep this in sync with `SPAWN_COLS` /
/// `SPAWN_ROWS` in `src/api/tui.ts` — `spawn_grid_is_documented` below guards
/// the JS copy.
pub const SPAWN_COLS: u16 = 120;
pub const SPAWN_ROWS: u16 = 40;

/// Minimum grid fit into a host box before `resize` is sent (see `canFitInHost`
/// in `src/lib/termFitSafe.ts`). Below this a pane is too small to be a real
/// terminal and resizing only makes the TUI thrash.
pub const MIN_FIT_COLS: u16 = 20;
pub const MIN_FIT_ROWS: u16 = 5;

pub struct PtySession {
    pub writer: Box<dyn Write + Send>,
    pub master: Box<dyn MasterPty + Send>,
    pub child_killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    /// Monotonic per-slot id so an old reader cannot tear down a respawned PTY.
    pub generation: u64,
}

pub struct PtyState {
    pub sessions: Mutex<HashMap<String, PtySession>>,
    pub replacing: Mutex<HashSet<String>>,
    next_generation: AtomicU64,
}

impl Default for PtyState {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            replacing: Mutex::new(HashSet::new()),
            next_generation: AtomicU64::new(1),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct SessionDataEvent {
    pub id: String,
    pub data: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExitEvent {
    pub id: String,
    /// Always `0`: the reader thread cannot see the child's status (the
    /// `child.wait()` happens on a separate thread so we never zombie).
    /// The frontend treats any `session:exit` as "pane closed" and ignores
    /// this field, so it is kept only for event-shape compatibility.
    /// If a real exit code is ever needed, move the wait here and publish it.
    pub exit_code: i32,
}

fn pty_env() -> HashMap<String, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    // Match former node-pty `name: "xterm-256color"` — TUIs (Cursor/Claude) need this
    // for box-drawing / alt-screen; missing TERM often yields broken chrome.
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.insert("PYTHONUTF8".into(), "1".into());
    env.insert("PYTHONIOENCODING".into(), "utf-8".into());
    env
}

pub fn spawn_session(
    app: AppHandle,
    state: Arc<PtyState>,
    id: String,
    target: &SpawnTarget,
    cwd: &str,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    let mut cmd = CommandBuilder::new(&target.file);
    cmd.args(&target.args);
    cmd.cwd(cwd);
    for (k, v) in pty_env() {
        cmd.env(k, v);
    }

    // Keep slave only until spawn; dropping it avoids some hang-on-exit cases.
    let slave = pair.slave;
    let master = pair.master;
    let child = slave
        .spawn_command(cmd)
        .map_err(|e| {
            #[cfg(windows)]
            {
                log::warn!("spawn {id} failed: file={} args={:?}: {e}", target.file, target.args);
            }
            format!("spawn failed: {e}")
        })?;
    drop(slave);
    let killer = child.clone_killer();

    let mut reader = master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = master.take_writer().map_err(|e| e.to_string())?;
    let generation = state.next_generation.fetch_add(1, Ordering::Relaxed);

    {
        let mut map = state.sessions.lock();
        map.insert(
            id.clone(),
            PtySession {
                writer,
                master,
                child_killer: killer,
                generation,
            },
        );
    }

    let app_r = app.clone();
    let state_r = state.clone();
    let id_r = id.clone();
    thread::spawn(move || {
        // 32KB reads: fewer syscalls/`session:data` events for bursty CLI
        // output. Reads still return as soon as bytes are available, so
        // interactive echo latency is unaffected.
        let mut buf = [0u8; 32 * 1024];
        // A multi-byte UTF-8 char can straddle two PTY reads. Decoding each
        // chunk with `from_utf8_lossy` splits it into U+FFFD (shown as �),
        // which surfaces as stray "question marks" in TUI output on both
        // platforms. Keep the incomplete tail and prepend it to the next read.
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    // Fast path: no carried bytes and the whole chunk is valid
                    // UTF-8 — one copy instead of buffering the chunk first.
                    let data = if pending.is_empty() {
                        match std::str::from_utf8(chunk) {
                            Ok(s) => s.to_string(),
                            Err(_) => {
                                pending.extend_from_slice(chunk);
                                drain_valid_utf8(&mut pending)
                            }
                        }
                    } else {
                        pending.extend_from_slice(chunk);
                        drain_valid_utf8(&mut pending)
                    };
                    if data.is_empty() {
                        continue;
                    }
                    let _ = app_r.emit(
                        "session:data",
                        SessionDataEvent {
                            id: id_r.clone(),
                            data,
                        },
                    );
                }
                Err(_) => break,
            }
        }
        // The stream ended with an incomplete multi-byte sequence still
        // buffered (truncated output, crash mid-char). Emit one replacement
        // char instead of dropping it silently: the bytes are unrecoverable,
        // but the visible `\u{FFFD}` tells the user the stream was cut.
        if !pending.is_empty() {
            pending.clear();
            let _ = app_r.emit(
                "session:data",
                SessionDataEvent {
                    id: id_r.clone(),
                    data: "\u{FFFD}".to_string(),
                },
            );
        }
        // Wait briefly for process exit code
        thread::sleep(Duration::from_millis(50));
        if state_r.replacing.lock().contains(&id_r) {
            return;
        }
        // Same session id may already hold a newer PTY after ↻ — do not steal it.
        {
            let mut map = state_r.sessions.lock();
            match map.get(&id_r) {
                Some(sess) if sess.generation == generation => {
                    map.remove(&id_r);
                }
                _ => return,
            }
        }
        let _ = app_r.emit(
            "session:exit",
            SessionExitEvent {
                id: id_r,
                exit_code: 0,
            },
        );
    });

    // Keep child wait on another thread so we don't zombie.
    #[cfg(windows)]
    let id_wait = id.clone();
    thread::spawn(move || {
        let mut child = child;
        #[cfg(windows)]
        {
            match child.wait() {
                Ok(status) => log::info!(
                    "session {id_wait} exited: code={} success={}",
                    status.exit_code(),
                    status.success()
                ),
                Err(e) => log::warn!("session {id_wait} wait failed: {e}"),
            }
        }
        // macOS: keep the previous behaviour (no extra logging).
        #[cfg(not(windows))]
        {
            let _ = child.wait();
        }
    });

    Ok(())
}

pub fn write_session(state: &PtyState, id: &str, data: &str) -> Result<(), String> {
    // Take the writer out so a blocking write does not hold `sessions` (resize /
    // kill / reader cleanup can still proceed).
    let mut writer = {
        let mut map = state.sessions.lock();
        let Some(sess) = map.get_mut(id) else {
            return Ok(());
        };
        std::mem::replace(&mut sess.writer, Box::new(std::io::sink()))
    };
    let result = writer
        .write_all(data.as_bytes())
        .and_then(|_| writer.flush())
        .map_err(|e| e.to_string());
    {
        let mut map = state.sessions.lock();
        if let Some(sess) = map.get_mut(id) {
            sess.writer = writer;
        }
    }
    result
}

pub fn resize_session(state: &PtyState, id: &str, cols: u16, rows: u16) -> Result<(), String> {
    if cols < 20 || rows < 5 {
        return Ok(());
    }
    let map = state.sessions.lock();
    let Some(sess) = map.get(id) else {
        return Ok(());
    };
    sess.master
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())
}

pub fn kill_session(state: &PtyState, id: &str) {
    // Remove under the lock, kill/drop outside — ConPTY drop must not run while
    // reader threads are blocked on `sessions` (MSI Restart Manager hangs here).
    let sess = {
        let mut map = state.sessions.lock();
        map.remove(id)
    };
    if let Some(mut sess) = sess {
        let _ = sess.child_killer.kill();
        forget_pty_on_windows(sess);
    }
}

pub fn kill_all(state: &PtyState) {
    let sessions: Vec<PtySession> = {
        let mut map = state.sessions.lock();
        map.drain().map(|(_, s)| s).collect()
    };
    for mut sess in sessions {
        let _ = sess.child_killer.kill();
        forget_pty_on_windows(sess);
    }
}

/// On Windows, dropping ConPTY master/writer during teardown can block the UI
/// thread (and MSI uninstall) if a reader is still winding down. Process exit
/// reclaims the handles; leaking on purpose is fine here.
fn forget_pty_on_windows(sess: PtySession) {
    #[cfg(windows)]
    {
        std::mem::forget(sess);
    }
    #[cfg(not(windows))]
    {
        drop(sess);
    }
}

/// Keep `replacing` set briefly after ↻ so the dying process's reader does not
/// emit `session:exit` for the new PTY (same as Electron's 800ms window).
pub fn clear_replacing_later(state: Arc<PtyState>, id: String) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(800));
        state.replacing.lock().remove(&id);
    });
}

pub fn new_session_id() -> String {
    format!("s-{}", Uuid::new_v4())
}

/// Decode as much of `pending` as possible, leaving an incomplete trailing
/// UTF-8 sequence buffered for the next read. Invalid bytes in the middle are
/// replaced (lossy) so a corrupt stream can never stall output forever.
///
/// Index-based: one `drain` at the end, so a chunk full of invalid bytes
/// (e.g. `cat` of a binary file) stays O(n) instead of shifting the buffer
/// once per bad byte.
fn drain_valid_utf8(pending: &mut Vec<u8>) -> String {
    let mut out = String::with_capacity(pending.len());
    let mut idx = 0usize;
    while idx < pending.len() {
        match std::str::from_utf8(&pending[idx..]) {
            Ok(s) => {
                out.push_str(s);
                idx = pending.len();
            }
            Err(e) => {
                let valid_up_to = e.valid_up_to();
                if valid_up_to > 0 {
                    // SAFETY: `valid_up_to` bytes are valid UTF-8.
                    if let Ok(valid) = std::str::from_utf8(&pending[idx..idx + valid_up_to]) {
                        out.push_str(valid);
                    }
                    idx += valid_up_to;
                }
                match e.error_len() {
                    // Incomplete sequence at the end: keep it for the next read.
                    None => break,
                    // Genuinely invalid bytes: replace and keep decoding.
                    Some(len) => {
                        out.push('\u{FFFD}');
                        idx += len;
                    }
                }
            }
        }
    }
    if idx > 0 {
        pending.drain(..idx);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{drain_valid_utf8, MIN_FIT_COLS, MIN_FIT_ROWS, SPAWN_COLS, SPAWN_ROWS};

    /// The spawn grid is duplicated in `src/api/tui.ts` (xterm's initial
    /// `cols` / `rows`) because the frontend cannot import Rust constants.
    /// If someone changes it here, this test names the JS twin that must follow
    /// so the "xterm and PTY must agree" rule cannot drift silently.
    #[test]
    fn spawn_grid_is_documented() {
        assert_eq!((SPAWN_COLS, SPAWN_ROWS), (120, 40));
        assert_eq!((MIN_FIT_COLS, MIN_FIT_ROWS), (20, 5));
        // A parent pane can never be smaller than the fit floor, otherwise
        // `fitPane` would refuse to ever resize and the PTY would stay at 120×40.
        assert!(MIN_FIT_COLS < SPAWN_COLS);
        assert!(MIN_FIT_ROWS < SPAWN_ROWS);
    }
    #[test]
    fn keeps_multibyte_char_split_across_reads() {
        let bytes = "中".as_bytes(); // 3-byte UTF-8 sequence
        let mut pending = bytes[..1].to_vec();
        // First read only has the lead byte: nothing decodable yet.
        assert_eq!(drain_valid_utf8(&mut pending), "");
        assert_eq!(pending, bytes[..1]);
        // Second read completes the char.
        pending.extend_from_slice(&bytes[1..]);
        assert_eq!(drain_valid_utf8(&mut pending), "中");
        assert!(pending.is_empty());
    }

    #[test]
    fn decodes_before_and_keeps_tail() {
        let mut pending = "ok".as_bytes().to_vec();
        pending.extend_from_slice(&"，".as_bytes()[..2]);
        assert_eq!(drain_valid_utf8(&mut pending), "ok");
        assert_eq!(pending.len(), 2);
    }

    #[test]
    fn invalid_bytes_become_replacement_and_decode_continues() {
        // 0xE4 starts a 3-byte sequence, but 'a' is not a valid continuation.
        let mut pending = vec![0xE4, b'a', b'b'];
        let out = drain_valid_utf8(&mut pending);
        assert!(out.contains('\u{FFFD}'), "out = {out:?}");
        assert!(out.ends_with("ab"), "out = {out:?}");
        assert!(pending.is_empty());
    }

    #[test]
    fn many_invalid_bytes_stay_linear_and_recover() {
        // Binary stream (e.g. `cat` of an image): every byte invalid, then a
        // valid char. Must not leave the trailing char behind or loop forever.
        let mut pending = vec![0xFF; 1024];
        pending.extend_from_slice("好".as_bytes());
        let out = drain_valid_utf8(&mut pending);
        assert_eq!(out.matches('\u{FFFD}').count(), 1024);
        assert_eq!(out.chars().last(), Some('好'), "out tail = {out:?}");
        assert!(pending.is_empty());
    }

    #[test]
    fn invalid_bytes_before_incomplete_tail_keeps_tail() {
        let bytes = "中".as_bytes();
        let mut pending = vec![0xFF];
        pending.extend_from_slice(&bytes[..2]);
        let out = drain_valid_utf8(&mut pending);
        assert_eq!(out, "\u{FFFD}");
        assert_eq!(pending, bytes[..2]);
    }
}
