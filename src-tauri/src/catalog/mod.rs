//! CLI catalog: bundled specs, remote overrides, and capability lookup.

pub mod adapter;
pub mod remote;
pub mod sessions;
pub mod sign;
pub mod spec;
pub mod validate;

use std::collections::HashSet;

use serde::Serialize;

pub use spec::{Capabilities, CatalogFile, CliSpec, CustomTool};

const BUNDLED_JSON: &str = include_str!("../../resources/cli-catalog.json");

pub fn bundled() -> CatalogFile {
    serde_json::from_str(BUNDLED_JSON).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStatus {
    pub bundled_version: u64,
    pub remote_version: Option<u64>,
    pub effective_version: u64,
    pub source: String,
    pub last_check_ms: Option<u64>,
    pub remote_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct CatalogRuntime {
    pub bundled: CatalogFile,
    pub remote: Option<CatalogFile>,
    pub custom: Vec<CustomTool>,
    pub effective: Vec<CliSpec>,
    pub last_check_ms: Option<u64>,
    pub highest_version: u64,
    pub remote_enabled: bool,
    pub last_error: Option<String>,
}

impl Default for CatalogRuntime {
    fn default() -> Self {
        let bundled = bundled();
        let highest = bundled.version;
        let mut runtime = Self {
            bundled,
            remote: None,
            custom: Vec::new(),
            effective: Vec::new(),
            last_check_ms: None,
            highest_version: highest,
            remote_enabled: true,
            last_error: None,
        };
        runtime.rebuild();
        runtime
    }
}

impl CatalogRuntime {
    pub fn new(
        remote: Option<CatalogFile>,
        custom: Vec<CustomTool>,
        last_check_ms: Option<u64>,
        highest_version: u64,
        remote_enabled: bool,
    ) -> Self {
        let bundled = bundled();
        let highest = highest_version.max(bundled.version);
        let mut runtime = Self {
            bundled,
            remote,
            custom,
            effective: Vec::new(),
            last_check_ms,
            highest_version: highest,
            remote_enabled,
            last_error: None,
        };
        runtime.rebuild();
        runtime
    }

    pub fn rebuild(&mut self) {
        let mut out: Vec<CliSpec> = self.bundled.clis.clone();

        if let Some(remote) = &self.remote {
            // Never let an older cached catalog override a newer bundled one.
            if remote.version > self.bundled.version {
                for spec in &remote.clis {
                    let existing = out.iter().position(|s| s.id == spec.id);
                    if let Some(index) = existing {
                        if out[index].protected {
                            // Built-in core adapters cannot be overridden remotely.
                            continue;
                        }
                        if spec.disabled {
                            out.remove(index);
                            continue;
                        }
                        out[index] = spec.clone();
                    } else if !spec.disabled {
                        out.push(spec.clone());
                    }
                }
            }
        }

        for tool in &self.custom {
            let spec = tool.to_spec();
            if let Some(index) = out.iter().position(|s| s.id == spec.id) {
                out[index] = spec;
            } else {
                out.push(spec);
            }
        }

        let mut seen = HashSet::new();
        out.retain(|spec| !spec.disabled && seen.insert(spec.id.clone()));
        self.effective = out;
    }

    pub fn spec(&self, id: &str) -> Option<&CliSpec> {
        self.effective.iter().find(|s| s.id == id)
    }

    pub fn specs(&self) -> &[CliSpec] {
        &self.effective
    }

    pub fn effective_version(&self) -> u64 {
        self.remote
            .as_ref()
            .filter(|remote| remote.version > self.bundled.version)
            .map(|remote| remote.version)
            .unwrap_or(self.bundled.version)
    }

    pub fn status(&self) -> CatalogStatus {
        let applied_remote = self
            .remote
            .as_ref()
            .filter(|remote| remote.version > self.bundled.version);
        let remote_version = applied_remote.map(|remote| remote.version);
        let source = if applied_remote.is_some() {
            "remote"
        } else {
            "bundled"
        };
        CatalogStatus {
            bundled_version: self.bundled.version,
            remote_version,
            effective_version: self.effective_version(),
            source: source.to_string(),
            last_check_ms: self.last_check_ms,
            remote_enabled: self.remote_enabled,
            error: self.last_error.clone(),
        }
    }

    /// Replace the remote catalog after signature/version validation.
    pub fn apply_remote(&mut self, remote: CatalogFile, checked_at_ms: u64) {
        self.highest_version = self.highest_version.max(remote.version);
        self.remote = Some(remote);
        self.last_check_ms = Some(checked_at_ms);
        self.last_error = None;
        self.rebuild();
    }

    pub fn set_custom(&mut self, custom: Vec<CustomTool>) {
        self.custom = custom;
        self.rebuild();
    }
}
