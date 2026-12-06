//! Tauri commands mirroring Electron `window.tui` IPC.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::artifacts::ArtifactsResult;
use crate::badge::apply_badge;
use crate::catalog::{
    adapter, remote as catalog_remote, CatalogRuntime, CatalogStatus,
};
use crate::cli_detect::{detect_tools, sort_tools_by_usage, tool_for_id, ToolInfo};
use crate::fs_text;
use crate::git;
use crate::platform::{folder_name, home_dir};
use crate::prefs::{load_prefs, merge_prefs, save_prefs, PrefsWithHome};
use crate::pty::{self, new_session_id};
use crate::resume::ResumeOpts;
use crate::spawn::{build_tool_target, ShellKind};
use crate::state::AppState;
use tauri::Emitter;

#[derive(Serialize)]
pub struct CliListResult {
    pub tools: Vec<ToolInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateResult {
    pub id: String,
    pub label: String,
    pub can_resume: bool,
    pub cli_session_id: Option<String>,
    pub known_before: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RespawnResult {
    pub ok: bool,
    pub used_bound: bool,
    pub cli_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverResult {
    pub cli_session_id: Option<String>,
}

#[derive(Serialize)]
pub struct FolderResult {
    pub canceled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

fn session_binding_enabled(catalog: &CatalogRuntime, cli_id: &str) -> bool {
    match catalog.spec(cli_id) {
        Some(spec) => spec
            .capabilities
            .resolved(&spec.resume, &spec.sessions, &spec.artifacts)
            .session_binding,
        // No spec: keep legacy native behavior.
        None => true,
    }
}

fn refresh_tools(app: &AppHandle, state: &AppState) -> Vec<ToolInfo> {
    let prefs = load_prefs(app);
    let specs = {
        let mut catalog = state.catalog.lock();
        catalog.remote_enabled = prefs.remote_catalog_enabled;
        catalog.set_custom(prefs.custom_tools.clone());
        catalog.specs().to_vec()
    };
    let tools = detect_tools(&specs);
    *state.tools.lock() = tools.clone();
    tools
}

#[tauri::command]
pub fn prefs_get(app: AppHandle) -> PrefsWithHome {
    PrefsWithHome {
        prefs: load_prefs(&app),
        home_dir: home_dir().to_string_lossy().to_string(),
    }
}

#[tauri::command]
pub async fn prefs_set(
    app: AppHandle,
    state: State<'_, AppState>,
    partial: Value,
) -> Result<PrefsWithHome, String> {
    let prefs = merge_prefs(load_prefs(&app), &partial);
    save_prefs(&app, &prefs)?;

    let touches_catalog = ["defaultShell", "remoteCatalogEnabled"]
        .iter()
        .any(|key| partial.get(*key).is_some());
    if touches_catalog {
        let specs = {
            let mut catalog = state.catalog.lock();
            catalog.remote_enabled = prefs.remote_catalog_enabled;
            catalog.set_custom(prefs.custom_tools.clone());
            catalog.specs().to_vec()
        };
        let tools = detect_tools(&specs);
        *state.tools.lock() = tools;
        let _ = app.emit("catalog:updated", state.catalog.lock().status());
    }

    Ok(PrefsWithHome {
        prefs,
        home_dir: home_dir().to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub async fn cli_list(app: AppHandle) -> CliListResult {
    let cached = {
        let state = app.state::<AppState>();
        let tools = state.tools.lock().clone();
        tools
    };
    let tools = if cached.is_empty() {
        let app2 = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app2.state::<AppState>();
            refresh_tools(&app2, &state)
        })
        .await
        .unwrap_or_default()
    } else {
        cached
    };
    let prefs = load_prefs(&app);
    CliListResult {
        tools: sort_tools_by_usage(&tools, &prefs.cli_counts),
    }
}

#[tauri::command]
pub fn catalog_status(state: State<'_, AppState>) -> CatalogStatus {
    state.catalog.lock().status()
}

#[tauri::command]
pub async fn catalog_check_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CatalogStatus, String> {
    let (enabled, highest) = {
        let catalog = state.catalog.lock();
        (catalog.remote_enabled, catalog.highest_version)
    };
    if !enabled {
        return Ok(state.catalog.lock().status());
    }

    let fetch_app = app.clone();
    let fetched = tauri::async_runtime::spawn_blocking(move || {
        let fetched = catalog_remote::fetch_and_prepare(highest)?;
        catalog_remote::persist_fetched(&fetch_app, &fetched, highest)?;
        Ok::<_, String>(fetched)
    })
    .await
    .map_err(|e| e.to_string())??;

    let checked_at = fetched.checked_at_ms;
    {
        let mut catalog = state.catalog.lock();
        catalog.apply_remote(fetched.file, checked_at);
    }
    refresh_tools(&app, &state);
    let status = state.catalog.lock().status();
    let _ = app.emit("catalog:updated", status.clone());
    Ok(status)
}

#[tauri::command]
pub async fn dialog_pick_folder(app: AppHandle) -> FolderResult {
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = tx.send(folder);
    });
    match rx.recv() {
        Ok(Some(fp)) => FolderResult {
            canceled: false,
            path: Some(fp.to_string()),
        },
        _ => FolderResult {
            canceled: true,
            path: None,
        },
    }
}

#[tauri::command]
pub fn window_focus(app: AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
    Ok(())
}

#[tauri::command]
pub fn badge_set(app: AppHandle, count: Option<i64>) -> Result<(), String> {
    apply_badge(&app, count.unwrap_or(0));
    Ok(())
}

#[tauri::command]
pub async fn session_create(
    app: AppHandle,
    state: State<'_, AppState>,
    cwd: Option<String>,
    cli_id: Option<String>,
) -> Result<CreateResult, String> {
    let cwd = cwd.unwrap_or_else(|| home_dir().to_string_lossy().to_string());
    if !Path::new(&cwd).is_dir() {
        return Err(format!("目录不存在: {cwd}"));
    }
    let tools = {
        let g = state.tools.lock();
        if g.is_empty() {
            drop(g);
            refresh_tools(&app, &state)
        } else {
            g.clone()
        }
    };
    let cli_id = cli_id
        .or_else(|| tools.first().map(|t| t.id.clone()))
        .ok_or_else(|| "未检测到可用 CLI".to_string())?;
    let tool = tool_for_id(&tools, &cli_id).ok_or_else(|| format!("未找到 CLI: {cli_id}"))?;

    let catalog = state.catalog.lock().clone();
    let mut prefs = load_prefs(&app);

    let id = new_session_id();
    let label = format!("{} · {}", tool.command, folder_name(&cwd));
    let known_before: Vec<String> = adapter::list_session_ids(&catalog, &cli_id, &cwd, None)
        .into_iter()
        .map(|e| e.id)
        .collect();

    // NOTE: do not pass `--session-id` to Pi. Current Pi treats unknown flags
    // as fatal ("Unknown option: --session-id" → exit 1), so the pane closed
    // immediately. Pi creates its own session id on disk; sema discovers and
    // binds it after the first submit (`session_discover_cli_session`).
    spawn_tool_session(
        &app,
        &state,
        &id,
        tool,
        &cli_id,
        &cwd,
        pty::SPAWN_COLS,
        pty::SPAWN_ROWS,
        &catalog,
        ShellKind::parse(&prefs.default_shell),
        &[],
    )?;

    *prefs.cli_counts.entry(cli_id.clone()).or_insert(0) += 1;
    save_prefs(&app, &prefs)?;

    let resume_ok = adapter::can_resume(&catalog, &cli_id, &cwd, None);
    Ok(CreateResult {
        id,
        label,
        can_resume: resume_ok,
        cli_session_id: None,
        known_before,
    })
}

fn clamp_pty_size(cols: Option<u16>, rows: Option<u16>) -> (u16, u16) {
    let c = cols.unwrap_or(pty::SPAWN_COLS).max(pty::MIN_FIT_COLS);
    let r = rows.unwrap_or(pty::SPAWN_ROWS).max(pty::MIN_FIT_ROWS);
    (c, r)
}

#[allow(clippy::too_many_arguments)]
fn spawn_tool_session(
    app: &AppHandle,
    state: &AppState,
    id: &str,
    tool: &ToolInfo,
    cli_id: &str,
    cwd: &str,
    cols: u16,
    rows: u16,
    catalog: &CatalogRuntime,
    shell: ShellKind,
    extra_args: &[String],
) -> Result<(), String> {
    let args = adapter::launch_args_for(catalog, cli_id, extra_args);
    let target = build_tool_target(tool, shell, &args);
    #[cfg(windows)]
    {
        log::info!(
            "session_create {id}: cli={cli_id} file={} args={:?} cwd={cwd}",
            target.file,
            target.args
        );
    }
    pty::spawn_session(
        app.clone(),
        state.pty.clone(),
        id.to_string(),
        &target,
        cwd,
        cols,
        rows,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_plain(
    app: &AppHandle,
    state: &AppState,
    id: &str,
    tool: &ToolInfo,
    cli_id: &str,
    cwd: &str,
    cols: u16,
    rows: u16,
    catalog: &CatalogRuntime,
    shell: ShellKind,
) -> Result<(), String> {
    spawn_tool_session(
        app, state, id, tool, cli_id, cwd, cols, rows, catalog, shell, &[],
    )
}

#[tauri::command]
pub async fn session_respawn(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    cwd: Option<String>,
    cli_id: String,
    cli_session_id: Option<String>,
    exclude_ids: Option<Vec<String>>,
    cols: Option<u16>,
    rows: Option<u16>,
) -> Result<RespawnResult, String> {
    let (pty_cols, pty_rows) = clamp_pty_size(cols, rows);
    let cwd = cwd.unwrap_or_else(|| home_dir().to_string_lossy().to_string());
    if !Path::new(&cwd).is_dir() {
        return Err(format!("目录不存在: {cwd}"));
    }
    let tools = state.tools.lock().clone();
    let tool = tool_for_id(&tools, &cli_id)
        .cloned()
        .ok_or_else(|| format!("未找到 CLI: {cli_id}"))?;
    let catalog = state.catalog.lock().clone();
    let prefs = load_prefs(&app);
    let shell = ShellKind::parse(&prefs.default_shell);

    let claimed = state.claims.lock().claimed_ids(&cli_id, &cwd, Some(&id));
    let selection = adapter::resolve_resume_selection(
        &catalog,
        &cli_id,
        &cwd,
        &ResumeOpts {
            resume: true,
            cli_session_id: cli_session_id.clone(),
            exclude_ids: exclude_ids.unwrap_or_default(),
            claimed_ids: claimed,
        },
        None,
    );

    {
        let mut claims = state.claims.lock();
        if let Some(ref rid) = selection.resolved_id {
            claims.bind_resume(&id, &cli_id, &cwd, Some(rid));
        } else {
            claims.clear_resume(&id);
        }
    }

    state.pty.replacing.lock().insert(id.clone());
    pty::kill_session(&state.pty, &id);

    let spawn_res = spawn_tool_session(
        &app,
        &state,
        &id,
        &tool,
        &cli_id,
        &cwd,
        pty_cols,
        pty_rows,
        &catalog,
        shell,
        &selection.args,
    );

    match spawn_res {
        Ok(()) => {
            // Do NOT clear `replacing` immediately — old PTY EOF would then emit
            // session:exit and the UI would close the freshly respawned pane.
            pty::clear_replacing_later(state.pty.clone(), id.clone());
            Ok(RespawnResult {
                ok: true,
                used_bound: selection.used_bound,
                cli_session_id: selection.resolved_id,
                fallback: None,
            })
        }
        Err(err) => {
            state.claims.lock().clear_resume(&id);
            if !selection.args.is_empty() {
                if spawn_plain(
                    &app,
                    &state,
                    &id,
                    &tool,
                    &cli_id,
                    &cwd,
                    pty_cols,
                    pty_rows,
                    &catalog,
                    shell,
                )
                .is_ok()
                {
                    let _ = app.emit(
                        "session:data",
                        pty::SessionDataEvent {
                            id: id.clone(),
                            data: "\r\n[sema] 续聊失败，已打开新会话。\r\n".into(),
                        },
                    );
                    pty::clear_replacing_later(state.pty.clone(), id.clone());
                    return Ok(RespawnResult {
                        ok: true,
                        used_bound: false,
                        cli_session_id: None,
                        fallback: Some(true),
                    });
                }
            }
            state.pty.replacing.lock().remove(&id);
            Err(format!("无法启动会话: {err}"))
        }
    }
}

/// Poll on-disk session ids after user submit. Must stay async — a sync
/// `thread::sleep` loop blocks Tauri's runtime so PTY `session:data` / writes
/// stall (looks like a freeze after Claude trust Enter, etc.).
#[tauri::command]
pub async fn session_discover_cli_session(
    app: AppHandle,
    cli_id: String,
    cwd: String,
    session_id: Option<String>,
    exclude_ids: Option<Vec<String>>,
) -> Result<DiscoverResult, String> {
    if cli_id.is_empty() || cli_id == "terminal" || cwd.is_empty() {
        return Ok(DiscoverResult {
            cli_session_id: None,
        });
    }
    let catalog = app.state::<AppState>().catalog.lock().clone();
    if !session_binding_enabled(&catalog, &cli_id) {
        return Ok(DiscoverResult {
            cli_session_id: None,
        });
    }
    let known_before: Vec<String> = adapter::list_session_ids(&catalog, &cli_id, &cwd, None)
        .into_iter()
        .map(|e| e.id)
        .collect();
    let sid = session_id.clone().unwrap_or_default();
    if !sid.is_empty() {
        app.state::<AppState>().claims.lock().clear_discover(&sid);
    }
    let exclude = exclude_ids.unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let claimed = {
            let state = app.state::<AppState>();
            let ids = state.claims.lock().claimed_ids(
                &cli_id,
                &cwd,
                if sid.is_empty() { None } else { Some(&sid) },
            );
            ids
        };
        let mut exclude_all = exclude.clone();
        exclude_all.extend(claimed);
        if let Some(picked) = adapter::pick_created(
            &catalog,
            &cli_id,
            &cwd,
            &known_before,
            &exclude_all,
            None,
        ) {
            if !sid.is_empty() {
                app.state::<AppState>().claims.lock().bind_discover(
                    &sid,
                    &cli_id,
                    &cwd,
                    Some(&picked),
                );
            }
            return Ok(DiscoverResult {
                cli_session_id: Some(picked),
            });
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    Ok(DiscoverResult {
        cli_session_id: None,
    })
}

/// If the CLI rotated session ids (e.g. Claude `/clear`), move our binding to the
/// newest on-disk id that is not owned by another pane.
///
/// When `timeout_ms` is omitted, polls up to 25s (rotation often lands after Enter).
/// Pass `0` for a single sync-style check (restore / idle).
#[tauri::command]
pub async fn session_follow_cli_session(
    state: State<'_, AppState>,
    cli_id: String,
    cwd: String,
    current_id: Option<String>,
    exclude_ids: Option<Vec<String>>,
    session_id: Option<String>,
    timeout_ms: Option<u64>,
) -> Result<DiscoverResult, String> {
    if cli_id.is_empty() || cli_id == "terminal" || cwd.is_empty() {
        return Ok(DiscoverResult {
            cli_session_id: None,
        });
    }
    let current = current_id.unwrap_or_default();
    if current.trim().is_empty() {
        return Ok(DiscoverResult {
            cli_session_id: None,
        });
    }
    let catalog = state.catalog.lock().clone();
    if !session_binding_enabled(&catalog, &cli_id) {
        return Ok(DiscoverResult {
            cli_session_id: None,
        });
    }
    let mut exclude = exclude_ids.unwrap_or_default();
    let sid = session_id.unwrap_or_default();
    {
        let claimed = state.claims.lock().claimed_ids(
            &cli_id,
            &cwd,
            if sid.is_empty() { None } else { Some(&sid) },
        );
        exclude.extend(claimed);
    }
    let wait_ms = timeout_ms.unwrap_or(25_000);
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        if let Some(picked) =
            adapter::follow_rotated(&catalog, &cli_id, &cwd, &current, &exclude, None)
        {
            if !sid.is_empty() {
                state
                    .claims
                    .lock()
                    .bind_discover(&sid, &cli_id, &cwd, Some(&picked));
            }
            return Ok(DiscoverResult {
                cli_session_id: Some(picked),
            });
        }
        if wait_ms == 0 || Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    Ok(DiscoverResult {
        cli_session_id: None,
    })
}

#[tauri::command]
pub fn session_kill(state: State<'_, AppState>, id: String) {
    state.claims.lock().clear_resume(&id);
    state.claims.lock().clear_discover(&id);
    pty::kill_session(&state.pty, &id);
}

#[tauri::command]
pub fn session_write(state: State<'_, AppState>, id: String, data: String) -> Result<(), String> {
    pty::write_session(&state.pty, &id, &data)
}

#[tauri::command]
pub fn session_resize(
    state: State<'_, AppState>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    pty::resize_session(&state.pty, &id, cols, rows)
}

/// Paste helper: when the clipboard has no text but holds an image, return an
/// address the CLI can use — copied file path, web image URL, or a temp PNG in
/// the app cache. `None` when there is no image. Win + Mac share this path.
/// Blocking clipboard/PNG work runs off the UI thread.
#[tauri::command]
pub async fn clipboard_image_ref(
    app: AppHandle,
    allow_html: Option<bool>,
) -> Option<String> {
    let allow_html = allow_html.unwrap_or(true);
    tokio::task::spawn_blocking(move || {
        crate::clipboard_image::read_clipboard_image_ref(&app, allow_html)
    })
    .await
    .ok()
    .flatten()
}

/// Make a native-image-paste CLI able to read the current clipboard image.
///
/// Those CLIs read the clipboard themselves, so the app only forwards the paste
/// key. On Windows some screenshot tools publish CF_DIB / CF_BITMAP only and the
/// CLI-side reader cannot decode it; rewriting the data as PNG + DIBV5 fixes the
/// silent no-op. Returns whether the clipboard currently holds a readable image.
#[tauri::command]
pub async fn clipboard_prepare_image_paste() -> bool {
    tokio::task::spawn_blocking(crate::clipboard_image::prepare_native_image_paste)
        .await
        .unwrap_or(false)
}

/// Read-only current git branch for pane footer.
/// Always returns a display string (`~` on any failure); never rejects the invoke.
#[tauri::command]
pub async fn git_branch(cwd: String) -> String {
    // Off the async runtime: git/where/which must not block or panic the UI.
    let joined = tokio::time::timeout(Duration::from_secs(3), async move {
        tokio::task::spawn_blocking(move || git::current_branch(&cwd)).await
    })
    .await;
    match joined {
        Ok(Ok(name)) => {
            if name.trim().is_empty() {
                git::BRANCH_FALLBACK.to_string()
            } else {
                name
            }
        }
        // JoinError (panic in worker), timeout, or unexpected → footer stays "~".
        _ => git::BRANCH_FALLBACK.to_string(),
    }
}

/// Max bytes of a frontend log line. A stray `JSON.stringify(cyclo)` must not
/// write megabytes into the log file.
const FRONTEND_LOG_MAX: usize = 8 * 1024;

/// Truncate a frontend message without splitting a multi-byte character.
fn truncate_log_message(message: &str) -> String {
    if message.len() <= FRONTEND_LOG_MAX {
        return message.to_string();
    }
    let mut end = FRONTEND_LOG_MAX;
    while end > 0 && !message.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…(truncated)", &message[..end])
}

/// Forward a frontend log line into the same log file the Rust side writes.
///
/// Release builds have no WebView console, so a `console.error` from the app
/// (boot restore failure, updater error) would otherwise vanish. `level` is
/// `"error"` / `"warn"` / `"info"`; anything else is treated as info.
#[tauri::command]
pub fn frontend_log(level: String, message: String) {
    let msg = truncate_log_message(&message);
    match level.trim().to_ascii_lowercase().as_str() {
        "error" => log::error!(target: "app_lib::frontend", "{msg}"),
        "warn" => log::warn!(target: "app_lib::frontend", "{msg}"),
        _ => log::info!(target: "app_lib::frontend", "{msg}"),
    }
}

#[tauri::command]
pub async fn read_text_file(path: String, max_bytes: Option<u64>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || fs_text::read_text_file(&path, max_bytes))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn write_text_file(path: String, contents: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || fs_text::write_text_file(&path, &contents))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn session_artifacts(
    state: State<'_, AppState>,
    cli_id: String,
    cwd: String,
    cli_session_id: Option<String>,
    since_seq: Option<u64>,
) -> Result<ArtifactsResult, String> {
    let id = cli_session_id.unwrap_or_default();
    if id.trim().is_empty() {
        return Ok(ArtifactsResult::default());
    }
    let session_id = id.trim().to_string();
    let since = since_seq;
    let catalog = state.catalog.lock().clone();
    let joined = tokio::time::timeout(Duration::from_secs(3), async move {
        tokio::task::spawn_blocking(move || {
            adapter::artifacts(
                &catalog,
                &cli_id,
                &cwd,
                &session_id,
                Some(home_dir().as_path()),
                since,
            )
        })
        .await
    })
    .await;
    match joined {
        Ok(Ok(result)) => Ok(result),
        _ => Ok(ArtifactsResult::default()),
    }
}

#[tauri::command]
pub async fn session_artifacts_seq(
    state: State<'_, AppState>,
    cli_id: String,
    cwd: String,
    cli_session_id: Option<String>,
) -> Result<u64, String> {
    let id = cli_session_id.unwrap_or_default();
    if id.trim().is_empty() {
        return Ok(0);
    }
    let session_id = id.trim().to_string();
    let catalog = state.catalog.lock().clone();
    tokio::time::timeout(Duration::from_secs(3), async move {
        tokio::task::spawn_blocking(move || {
            adapter::artifacts_seq(
                &catalog,
                &cli_id,
                &cwd,
                &session_id,
                Some(home_dir().as_path()),
            )
        })
        .await
    })
    .await
    .map_err(|_| "session artifacts seq timed out".to_string())?
    .map_err(|e| e.to_string())
}

/// Quote a path/URL for `cmd /C start "" <quoted>` so `&` is not a command separator.
#[cfg(any(windows, test))]
pub(crate) fn quote_cmd_start_target(target: &str) -> String {
    let escaped = target.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn file_url_from_path(path: &Path) -> Result<String, String> {
    if !path.is_file() {
        return Err("not found".into());
    }
    let unified = path.to_string_lossy().replace('\\', "/");
    let url = if unified.starts_with('/') {
        format!("file://{unified}")
    } else {
        format!("file:///{unified}")
    };
    Ok(url)
}

fn resolve_open_external_target(target: &str) -> Result<String, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("empty target".into());
    }
    if trimmed.starts_with("file://") {
        let parsed = trimmed
            .parse::<tauri::Url>()
            .map_err(|e| format!("invalid url: {e}"))?;
        let path = parsed
            .to_file_path()
            .map_err(|_| "file url is not a local path".to_string())?;
        return file_url_from_path(&path);
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        if !crate::openable_url::is_openable_http_url(trimmed) {
            return Err("invalid url".into());
        }
        return Ok(trimmed.to_string());
    }
    file_url_from_path(Path::new(trimmed))
}

#[tauri::command]
pub fn open_external(target: String) -> Result<(), String> {
    let open_target = resolve_open_external_target(&target)?;

    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        Command::new("open")
            .arg(&open_target)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(windows)]
    {
        use crate::spawn::CREATE_NO_WINDOW;
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        let quoted = quote_cmd_start_target(&open_target);
        Command::new(comspec)
            .args(["/C", "start"])
            .raw_arg("\"\"")
            .raw_arg(&quoted)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Open a local directory in the system file manager (Finder / Explorer).
#[tauri::command]
pub fn open_path(path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("empty path".into());
    }
    let p = std::path::PathBuf::from(trimmed);
    if !p.is_dir() {
        return Err("not a directory".into());
    }

    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        Command::new("open")
            .arg(&p)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(windows)]
    {
        use crate::spawn::CREATE_NO_WINDOW;
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        // `explorer <dir>` opens the folder. Do not CREATE_NO_WINDOW on explorer
        // itself — hide only the cmd wrapper. `start "" <dir>` also works.
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        let as_str = p.to_string_lossy();
        let quoted = quote_cmd_start_target(as_str.as_ref());
        Command::new(comspec)
            .args(["/C", "start"])
            .raw_arg("\"\"")
            .raw_arg(&quoted)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{quote_cmd_start_target, resolve_open_external_target, truncate_log_message};
    use std::fs;
    use std::path::Path;

    #[test]
    fn quotes_windows_start_target_with_ampersand() {
        assert_eq!(
            quote_cmd_start_target("https://example.com/q?a=1&b=2"),
            "\"https://example.com/q?a=1&b=2\""
        );
    }

    #[test]
    fn resolve_open_external_accepts_file_url_for_existing_file() {
        let dir = std::env::temp_dir().join(format!("sema-open-ext-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let page = dir.join("page.html");
        fs::write(&page, "<html></html>").unwrap();
        let unified = page.to_string_lossy().replace('\\', "/");
        let url = if unified.starts_with('/') {
            format!("file://{unified}")
        } else {
            format!("file:///{unified}")
        };
        assert!(resolve_open_external_target(&url).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_open_external_maps_existing_path_to_file_url() {
        let dir = std::env::temp_dir().join(format!("sema-open-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let page = dir.join("notes.md");
        fs::write(&page, "# x").unwrap();
        let resolved = resolve_open_external_target(page.to_str().unwrap()).unwrap();
        assert!(resolved.starts_with("file://"));
        assert!(Path::new(page.to_str().unwrap()).is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- frontend_log truncation ----

    #[test]
    fn short_log_message_is_unchanged() {
        assert_eq!(truncate_log_message("boom"), "boom");
        assert_eq!(truncate_log_message(""), "");
    }

    #[test]
    fn long_ascii_message_is_truncated() {
        let long = "x".repeat(super::FRONTEND_LOG_MAX + 100);
        let out = truncate_log_message(&long);
        assert!(out.ends_with("…(truncated)"));
        assert!(out.len() < long.len());
        // Kept the cap, plus the marker.
        assert_eq!(out.len(), super::FRONTEND_LOG_MAX + "…(truncated)".len());
    }

    #[test]
    fn truncation_never_splits_a_multibyte_char() {
        // Every char is 3 bytes, so the byte cap lands mid-character.
        let long = "中".repeat(super::FRONTEND_LOG_MAX);
        let out = truncate_log_message(&long);
        // Must be valid UTF-8 that ends on a char boundary (no panic above,
        // and slicing back out is safe).
        let body = out.trim_end_matches("…(truncated)");
        assert!(body.chars().all(|c| c == '中'));
        assert!(body.len() <= super::FRONTEND_LOG_MAX);
        assert!(body.len() % 3 == 0, "split a 3-byte char");
    }

    #[test]
    fn message_exactly_at_the_cap_is_kept() {
        let exact = "y".repeat(super::FRONTEND_LOG_MAX);
        assert_eq!(truncate_log_message(&exact), exact);
    }
}
