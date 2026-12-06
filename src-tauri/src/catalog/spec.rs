//! Declarative CLI catalog types.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogFile {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub generated_at: Option<String>,
    #[serde(default)]
    pub clis: Vec<CliSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliSpec {
    pub id: String,
    pub label: String,
    /// Native adapter id. When set, resume/artifacts use the Rust modules.
    #[serde(default)]
    pub native: Option<String>,
    pub bin: BinSpec,
    #[serde(default)]
    pub trust_args: Vec<String>,
    #[serde(default)]
    pub resume: ResumeSpec,
    #[serde(default)]
    pub sessions: Option<SessionsSpec>,
    #[serde(default)]
    pub artifacts: ArtifactsSpec,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub disabled: bool,
    /// Built-in entries cannot be disabled by a remote catalog.
    #[serde(default)]
    pub protected: bool,
    /// Show even when PATH resolution fails (custom commands / aliases).
    #[serde(default)]
    pub always_show: bool,
    /// True only for user-defined entries.
    #[serde(default)]
    pub custom: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinSpec {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

impl BinSpec {
    pub fn commands(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(command) = &self.command {
            let trimmed = command.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
        for candidate in &self.candidates {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() && !out.iter().any(|c| c == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeSpec {
    #[serde(default)]
    pub continue_args: Vec<String>,
    #[serde(default)]
    pub id_args: Vec<String>,
}

impl ResumeSpec {
    pub fn args_for_id(&self, id: &str) -> Vec<String> {
        let id = id.trim();
        if id.is_empty() || self.id_args.is_empty() {
            return Vec::new();
        }
        self.id_args
            .iter()
            .map(|arg| arg.replace("{id}", id))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsSpec {
    pub kind: SessionKind,
    pub root: String,
    #[serde(default)]
    pub id: IdSource,
    #[serde(default)]
    pub time: TimeSource,
    /// Dot-separated path into each JSON record, e.g. `message.content`.
    #[serde(default)]
    pub text_path: Option<String>,
    /// Optional file extension filter for directory-based stores.
    #[serde(default)]
    pub file_ext: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionKind {
    Jsonl,
    Json,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum IdSource {
    #[default]
    FilenameStem,
    Filename,
    DirName,
    JsonField(String),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TimeSource {
    #[default]
    Mtime,
    Now,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsSpec {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub resume: bool,
    #[serde(default)]
    pub resume_by_id: bool,
    #[serde(default)]
    pub session_binding: bool,
    #[serde(default)]
    pub artifacts: bool,
    /// The CLI binds its own "paste image from clipboard" key and reads the
    /// system clipboard bitmap itself (save temp file → `[image #1]`).
    ///
    /// When true, the frontend must **let the paste keystroke through to the
    /// PTY** instead of reading the clipboard and writing a path: these TUIs
    /// intercept the key, call their own clipboard reader, save a temp file and
    /// insert that path. A path we synthesize is never seen by them.
    ///
    /// No bundled CLI sets this today: Claude / OpenCode were moved to the
    /// default path-paste flow (a huge clipboard bitmap stalled their TUI).
    /// The capability stays for a future CLI that genuinely needs it.
    #[serde(default)]
    pub native_image_paste: bool,
    /// On macOS this CLI binds `ctrl+v` (not `cmd+v`) as its paste key.
    ///
    /// Pi does exactly that: its keybinding table is
    /// `windowsKeybindings ? ["alt+v", "ctrl+v"] : "ctrl+v"`. macOS terminals
    /// normally reserve Ctrl+V for `^V` (literal-next), so this must stay off
    /// for the system shell — only CLIs that actually want it set it.
    #[serde(default)]
    pub mac_ctrl_v_paste: bool,
}

impl Capabilities {
    /// Fill unset booleans from the declarative spec so catalog authors do not
    /// have to repeat capabilities.
    pub fn resolved(&self, resume: &ResumeSpec, sessions: &Option<SessionsSpec>, artifacts: &ArtifactsSpec) -> Self {
        let mut out = self.clone();
        if !out.resume && (!resume.continue_args.is_empty() || !resume.id_args.is_empty()) {
            out.resume = true;
        }
        if !out.resume_by_id && !resume.id_args.is_empty() {
            out.resume_by_id = true;
        }
        if !out.session_binding && sessions.is_some() {
            out.session_binding = true;
        }
        if !out.artifacts && artifacts.enabled && sessions.is_some() {
            out.artifacts = true;
        }
        out
    }
}

/// User-defined CLI entry stored in prefs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomTool {
    pub id: String,
    pub label: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub trust_args: Vec<String>,
    #[serde(default)]
    pub continue_args: Vec<String>,
    #[serde(default)]
    pub id_args: Vec<String>,
    #[serde(default)]
    pub sessions: Option<SessionsSpec>,
    #[serde(default)]
    pub artifacts: ArtifactsSpec,
}

impl CustomTool {
    pub fn to_spec(&self) -> CliSpec {
        let resume = ResumeSpec {
            continue_args: self.continue_args.clone(),
            id_args: self.id_args.clone(),
        };
        let capabilities = Capabilities::default().resolved(&resume, &self.sessions, &self.artifacts);
        CliSpec {
            id: self.id.clone(),
            label: self.label.clone(),
            native: None,
            bin: BinSpec {
                command: Some(self.command.clone()),
                candidates: Vec::new(),
                args: self.args.clone(),
            },
            trust_args: self.trust_args.clone(),
            resume,
            sessions: self.sessions.clone(),
            artifacts: self.artifacts.clone(),
            capabilities,
            disabled: false,
            protected: false,
            always_show: true,
            custom: true,
        }
    }
}

#[cfg(test)]
mod caps_tests {
    use super::Capabilities;

    #[test]
    fn deserializes_paste_capabilities_from_camel_case() {
        // Exactly the keys the bundled catalog uses.
        let json = serde_json::json!({
            "resume": true,
            "resumeById": true,
            "sessionBinding": true,
            "artifacts": true,
            "nativeImagePaste": true,
            "macCtrlVPaste": true
        });
        let caps: Capabilities = serde_json::from_value(json).expect("parse");
        assert!(caps.native_image_paste);
        assert!(caps.mac_ctrl_v_paste);
    }

    #[test]
    fn serializes_paste_capabilities_as_camel_case() {
        // The frontend reads camelCase; a snake_case leak here would silently
        // disable both features in the UI.
        let caps = Capabilities {
            native_image_paste: true,
            mac_ctrl_v_paste: true,
            ..Default::default()
        };
        let v = serde_json::to_value(&caps).expect("serialize");
        assert_eq!(v["nativeImagePaste"], true);
        assert_eq!(v["macCtrlVPaste"], true);
        assert!(v.get("native_image_paste").is_none());
    }
}
