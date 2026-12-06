mod artifacts;
mod badge;
pub mod catalog;
mod claims;
mod cli_detect;
mod clipboard_image;
mod commands;
mod fs_text;
mod git;
#[cfg(target_os = "macos")]
mod mac_traffic_lights;
mod openable_url;
mod pane_webview;
mod platform;
mod prefs;
mod pty;
mod resume;
mod spawn;
mod state;
mod webview_cache;

use std::sync::Arc;

use tauri::{Emitter, Manager};

use crate::badge::apply_badge;
use crate::cli_detect::detect_tools;
use crate::platform::enrich_path_for_gui_launch;
use crate::pty::kill_all;
use crate::state::AppState;
use crate::webview_cache::bust_if_version_changed;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    enrich_path_for_gui_launch();

    tauri::Builder::default()
        // macOS: Tauri installs a default menu whose Edit submenu binds Cmd+C /
        // Cmd+V / Cmd+A as accelerators. AppKit consumes those key equivalents
        // before the webview sees them, so `Cmd+V` never reaches xterm — the
        // keydown is simply missing and only a stray keyup arrives. That is why
        // paste-on-Cmd+V did nothing while Ctrl+V worked.
        //
        // We build the same menu minus those accelerators: the App submenu
        // (About/Hide/Quit) and View/Window/Help stay, and copy/paste/select-all
        // are handled by `clipboardAction` inside each pane.
        .menu(macos_menu_without_edit_accels)
        // Never let Tauri install its accelerator-bearing default on top.
        .enable_macos_default_menu(false)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState::default())
        .setup(|app| {
            // Logging is on in release builds too: `log::info!` / `log::warn!`
            // are the only way to diagnose field reports (clipboard paste
            // branch, PTY UTF-8 decoding, git fallbacks). Without this the
            // shipping app drops every diagnostic.
            //
            // Release: `Warn` to the OS log dir only — `Info` + stdout would
            // grow a file on every PTY/paste event and flush to a console that
            // GUI builds do not have. The log dir is platform-standard:
            //   macOS   ~/Library/Logs/com.sema.app
            //   Windows %LOCALAPPDATA%\com.sema.app\logs
            // Dev keeps `Info` on stdout so `tauri:dev` stays readable.
            let log_builder = if cfg!(debug_assertions) {
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Info)
            } else {
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Warn)
                    // Our own modules log at Info for diagnostics. The lib crate
                    // is named `app_lib` (see `[lib] name` in Cargo.toml), so
                    // filter on that prefix — `"sema"` would never match and
                    // every diagnostic would be dropped.
                    .level_for("app_lib", log::LevelFilter::Info)
                    .targets([tauri_plugin_log::Target::new(
                        tauri_plugin_log::TargetKind::LogDir { file_name: None },
                    )])
                    // Keep one rolling file bounded instead of growing forever.
                    .max_file_size(512 * 1024)
                    .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepOne)
            };
            app.handle().plugin(log_builder.build())?;
            // Windows taskbar / window chrome: apply embedded default icon explicitly.
            // macOS Dock in `tauri dev` is set by Tauri from icons/icon.icns|png on Ready.
            if let Some(icon) = app.default_window_icon().cloned() {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_icon(icon);
                }
            }
            #[cfg(target_os = "macos")]
            if let Some(win) = app.get_webview_window("main") {
                mac_traffic_lights::configure_window(&win);
            }
            // After updater install, WebView may still serve cached index/JS/CSS
            // (no right-click refresh). Clear once per package version bump.
            if let Some(win) = app.get_webview_window("main") {
                bust_if_version_changed(app.handle(), &win);
            }
            // Do not block setup/first paint on PATH probes (where/which) or
            // network. Load the local catalog, detect tools, then check remote.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let prefs = crate::prefs::load_prefs(&handle);
                let mut runtime = crate::catalog::remote::load_runtime(
                    &handle,
                    prefs.custom_tools.clone(),
                    prefs.remote_catalog_enabled,
                );
                let mut specs = runtime.specs().to_vec();
                if let Some(state) = handle.try_state::<AppState>() {
                    *state.catalog.lock() = runtime.clone();
                }
                let mut tools = detect_tools(&specs);
                if let Some(state) = handle.try_state::<AppState>() {
                    *state.tools.lock() = tools.clone();
                }

                if !prefs.remote_catalog_enabled {
                    return;
                }
                let highest = runtime.highest_version;
                match crate::catalog::remote::fetch_and_prepare(highest) {
                    Ok(fetched) => {
                        if crate::catalog::remote::persist_fetched(&handle, &fetched, highest)
                            .is_err()
                        {
                            return;
                        }
                        let checked_at = fetched.checked_at_ms;
                        runtime.apply_remote(fetched.file, checked_at);
                        specs = runtime.specs().to_vec();
                        tools = detect_tools(&specs);
                        if let Some(state) = handle.try_state::<AppState>() {
                            *state.catalog.lock() = runtime.clone();
                            *state.tools.lock() = tools;
                        }
                        let _ = handle.emit("catalog:updated", runtime.status());
                    }
                    Err(err) => {
                        log::info!("catalog update skipped: {err}");
                        if let Some(state) = handle.try_state::<AppState>() {
                            state.catalog.lock().last_error = Some(err);
                        }
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::prefs_get,
            commands::prefs_set,
            commands::cli_list,
            commands::catalog_status,
            commands::catalog_check_update,
            commands::dialog_pick_folder,
            commands::window_focus,
            commands::badge_set,
            commands::session_create,
            commands::session_respawn,
            commands::session_discover_cli_session,
            commands::session_follow_cli_session,
            commands::session_kill,
            commands::session_write,
            commands::session_resize,
            commands::clipboard_image_ref,
            commands::clipboard_prepare_image_paste,
            commands::frontend_log,
            commands::git_branch,
            commands::read_text_file,
            commands::write_text_file,
            commands::session_artifacts,
            commands::session_artifacts_seq,
            commands::open_external,
            commands::open_path,
            pane_webview::pane_webview_open,
            pane_webview::pane_webview_set_bounds,
            pane_webview::pane_webview_set_visible,
            pane_webview::pane_webview_set_hit_test,
            pane_webview::pane_webview_close,
        ])
        .on_window_event(|window, event| {
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::Resized(_) = event {
                // Windowed + fullscreen: keep lights in the same 38px strip as HTML bar.
                mac_traffic_lights::reapply(window);
                let win = window.clone();
                std::thread::spawn(move || {
                    for ms in [100_u64, 400] {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        let w = win.clone();
                        let _ = win.run_on_main_thread(move || {
                            mac_traffic_lights::reapply(&w);
                        });
                    }
                });
            }
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                apply_badge(window.app_handle(), 0);
                #[cfg(windows)]
                {
                    // Kill PTY tree + force exit so nothing headless remains for uninstallers.
                    if let Some(state) = window.try_state::<AppState>() {
                        let pty = Arc::clone(&state.pty);
                        std::thread::spawn(move || {
                            kill_all(&pty);
                            kill_self_process_tree();
                        });
                    } else {
                        std::thread::spawn(kill_self_process_tree);
                    }
                    window.app_handle().exit(0);
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                apply_badge(app_handle, 0);
                // Windows close path already kill_all + taskkill; sync ConPTY teardown here
                // can hang the process and leave a headless zombie for uninstallers.
                #[cfg(not(windows))]
                if let Some(state) = app_handle.try_state::<AppState>() {
                    kill_all(&state.pty);
                }
            }
        });
}

/// `taskkill /T` on our pid: drops ConPTY cmd/CLI grandchildren that survive ChildKiller.
#[cfg(windows)]
fn kill_self_process_tree() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let pid = std::process::id().to_string();
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

// silence unused import in some cfgs
#[allow(dead_code)]
fn _arc_marker() -> Arc<()> {
    Arc::new(())
}

/// macOS menu: the default Tauri menu without the Edit accelerators.
///
/// AppKit resolves menu key equivalents before delivering the event to the
/// webview, so a Cmd+V accelerator here makes `Cmd+V` invisible to xterm. The
/// pane handles copy/paste/select-all itself, so those items only need to exist
/// for discoverability — the plain-letter keys are left unbound.
///
/// Everything else (About / Hide / Quit, View › Fullscreen, Window, Help) is
/// kept so the app still behaves like a normal macOS app: dropping the whole
/// menu would also drop Cmd+Q and the app menu.
#[cfg(target_os = "macos")]
fn macos_menu_without_edit_accels<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, PredefinedMenuItem, Submenu};

    let pkg = app.package_info();
    let about = tauri::menu::AboutMetadata {
        name: Some(pkg.name.clone()),
        version: Some(pkg.version.to_string()),
        ..Default::default()
    };

    let app_menu = Submenu::with_items(
        app,
        pkg.name.clone(),
        true,
        &[
            &PredefinedMenuItem::about(app, None, Some(about))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            // `quit` needs Cmd+Q, which the webview never uses — safe to keep.
            &PredefinedMenuItem::quit(app, None)?,
        ],
    )?;

    // Plain items, NOT `PredefinedMenuItem`: muda hard-codes Cmd+C / Cmd+V /
    // Cmd+X / Cmd+A accelerators on those (see `muda::items::predefined`), which
    // is exactly what swallowed Cmd+V before. `MenuItem` with no accelerator
    // performs no action, so these exist only as visual affordances — the real
    // copy/paste/select-all runs in `clipboardAction` per pane.
    use tauri::menu::MenuItem;
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &MenuItem::with_id(app, "edit-cut", "Cut", true, None::<&str>)?,
            &MenuItem::with_id(app, "edit-copy", "Copy", true, None::<&str>)?,
            &MenuItem::with_id(app, "edit-paste", "Paste", true, None::<&str>)?,
            &MenuItem::with_id(app, "edit-select-all", "Select All", true, None::<&str>)?,
        ],
    )?;

    let view_menu = Submenu::with_items(
        app,
        "View",
        true,
        &[&PredefinedMenuItem::fullscreen(app, None)?],
    )?;

    let window_menu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;

    let help_menu = Submenu::with_items(app, "Help", true, &[])?;

    Menu::with_items(
        app,
        &[&app_menu, &edit_menu, &view_menu, &window_menu, &help_menu],
    )
}

/// Non-macOS: no custom menu (Windows/Linux render none by default).
#[cfg(not(target_os = "macos"))]
fn macos_menu_without_edit_accels<R: tauri::Runtime>(
    _app: &tauri::AppHandle<R>,
) -> tauri::Result<tauri::menu::Menu<R>> {
    tauri::menu::Menu::new(_app)
}
