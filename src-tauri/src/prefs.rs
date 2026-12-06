//! Prefs JSON compatible with Electron sema.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::catalog::CustomTool;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefs {
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub cli_counts: HashMap<String, u64>,
    #[serde(default)]
    pub split: Option<Value>,
    #[serde(default)]
    pub layout: Option<Value>,
    #[serde(default = "default_doc_font_size")]
    pub doc_font_size: u32,
    #[serde(default = "default_term_font_size")]
    pub term_font_size: u32,
    #[serde(default = "default_shell")]
    pub default_shell: String,
    /// Remote catalog updates are off by default: the signed remote fetch
    /// needs a `CATALOG_SIGNING_KEY` secret + the `catalog` GitHub workflow,
    /// which is no longer published. Bundled catalog is authoritative.
    #[serde(default)]
    pub remote_catalog_enabled: bool,
    /// Legacy: user-defined CLI entries used to be configurable here. The
    /// picker no longer offers it (the bundled + remote catalog covers 19 CLIs,
    /// and the extra fields — `--resume {id}`, session dir — needed internal
    /// knowledge nobody could fill in correctly). The field stays so an older
    /// `prefs.json` still deserializes; it is ignored and dropped on next save.
    #[serde(default, skip_serializing)]
    pub custom_tools: Vec<CustomTool>,
}

fn default_shell() -> String {
    "auto".into()
}

fn default_sidebar_width() -> u32 {
    160
}

fn default_doc_font_size() -> u32 {
    13
}

fn default_term_font_size() -> u32 {
    11
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            sidebar_width: 160,
            sidebar_collapsed: false,
            cli_counts: HashMap::new(),
            split: None,
            layout: None,
            doc_font_size: 13,
            term_font_size: 11,
            default_shell: default_shell(),
            remote_catalog_enabled: false,
            custom_tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefsWithHome {
    #[serde(flatten)]
    pub prefs: Prefs,
    pub home_dir: String,
}

fn prefs_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("prefs.json"))
}

/// Prefer Tauri app data; if missing, migrate once from legacy Electron `sema/` dir.
fn legacy_electron_prefs_path() -> Option<PathBuf> {
    let base = dirs::data_dir()?;
    #[cfg(target_os = "macos")]
    {
        // Electron used ~/Library/Application Support/sema/
        return Some(base.join("sema").join("prefs.json"));
    }
    #[cfg(windows)]
    {
        return Some(base.join("sema").join("prefs.json"));
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        Some(base.join("sema").join("prefs.json"))
    }
}

pub fn load_prefs(app: &AppHandle) -> Prefs {
    let Ok(path) = prefs_path(app) else {
        return Prefs::default();
    };
    if let Ok(s) = fs::read_to_string(&path) {
        return serde_json::from_str(&s).unwrap_or_default();
    }
    if let Some(legacy) = legacy_electron_prefs_path() {
        if let Ok(s) = fs::read_to_string(&legacy) {
            if let Ok(prefs) = serde_json::from_str::<Prefs>(&s) {
                let _ = save_prefs(app, &prefs);
                return prefs;
            }
        }
    }
    Prefs::default()
}

pub fn save_prefs(app: &AppHandle, prefs: &Prefs) -> Result<(), String> {
    let path = prefs_path(app)?;
    let s = serde_json::to_string_pretty(prefs).map_err(|e| e.to_string())?;
    fs::write(path, s).map_err(|e| e.to_string())
}

pub fn merge_prefs(mut prefs: Prefs, partial: &Value) -> Prefs {
    if let Some(v) = partial.get("sidebarWidth") {
        if let Some(n) = v.as_u64() {
            prefs.sidebar_width = n as u32;
        }
    }
    if let Some(v) = partial.get("sidebarCollapsed") {
        if let Some(b) = v.as_bool() {
            prefs.sidebar_collapsed = b;
        }
    }
    if partial.get("split").is_some() {
        prefs.split = partial.get("split").cloned();
    }
    if partial.get("layout").is_some() {
        prefs.layout = partial.get("layout").cloned();
    }
    if let Some(counts) = partial.get("cliCounts").and_then(|v| v.as_object()) {
        for (k, v) in counts {
            if let Some(n) = v.as_u64() {
                prefs.cli_counts.insert(k.clone(), n);
            }
        }
    }
    if let Some(v) = partial.get("docFontSize") {
        if let Some(n) = v.as_u64() {
            prefs.doc_font_size = n.clamp(10, 28) as u32;
        }
    }
    if let Some(v) = partial.get("termFontSize") {
        if let Some(n) = v.as_u64() {
            prefs.term_font_size = n.clamp(8, 24) as u32;
        }
    }
    if let Some(v) = partial.get("defaultShell").and_then(|v| v.as_str()) {
        let value = v.trim().to_ascii_lowercase();
        prefs.default_shell = match value.as_str() {
            "cmd" | "powershell" | "pwsh" | "zsh" | "bash" | "sh" => value,
            _ => "auto".into(),
        };
    }
    if let Some(v) = partial.get("remoteCatalogEnabled").and_then(|v| v.as_bool()) {
        prefs.remote_catalog_enabled = v;
    }
    // `customTools` is no longer accepted: the picker stopped exposing it. An
    // existing value is kept in memory for this session (see `Prefs`) but never
    // written back, so the stale entries disappear on the next save.
    prefs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_custom_tools_still_deserialize() {
        // A `prefs.json` written by an older build carried `customTools`; it
        // must not fail to load (that would reset every other preference).
        let legacy = serde_json::json!({
            "sidebarWidth": 200,
            "customTools": [{
                "id": "custom-my-agent",
                "label": "My Agent",
                "command": "agent",
                "continueArgs": ["--continue"]
            }]
        });
        let prefs: Prefs = serde_json::from_value(legacy).expect("legacy prefs must parse");
        assert_eq!(prefs.sidebar_width, 200);
        assert_eq!(prefs.custom_tools.len(), 1);
    }

    #[test]
    fn custom_tools_are_not_written_back() {
        // `skip_serializing` keeps the removed feature out of new saves, so the
        // stale entries vanish on the next write instead of lingering forever.
        let mut prefs = Prefs::default();
        prefs.custom_tools = vec![CustomTool {
            id: "custom-x".into(),
            label: "X".into(),
            command: "x".into(),
            ..Default::default()
        }];
        let json = serde_json::to_value(&prefs).expect("serialize");
        assert!(json.get("customTools").is_none());
    }

    #[test]
    fn merge_ignores_incoming_custom_tools() {
        // The picker no longer sends this key, but a stale client or a hand
        // edited prefs file must not be able to re-introduce entries.
        let mut prefs = Prefs::default();
        let partial = serde_json::json!({ "customTools": [{ "id": "y", "label": "Y", "command": "y" }] });
        prefs = merge_prefs(prefs, &partial);
        assert!(prefs.custom_tools.is_empty());
    }
}
