use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::catalog::CatalogRuntime;
use crate::claims::ClaimState;
use crate::cli_detect::ToolInfo;
use crate::pty::PtyState;

pub struct AppState {
    pub tools: Mutex<Vec<ToolInfo>>,
    pub catalog: Mutex<CatalogRuntime>,
    pub pty: Arc<PtyState>,
    pub claims: Mutex<ClaimState>,
    /// pane id -> child webview label (`pane-wv-...`)
    pub pane_webviews: Mutex<HashMap<String, String>>,
    /// Serialize child webview open/close/bounds/visible (WKWebView races can panic wry).
    pub pane_webview_ops: Mutex<()>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            tools: Mutex::new(Vec::new()),
            catalog: Mutex::new(CatalogRuntime::default()),
            pty: Arc::new(PtyState::default()),
            claims: Mutex::new(ClaimState::default()),
            pane_webviews: Mutex::new(HashMap::new()),
            pane_webview_ops: Mutex::new(()),
        }
    }
}
