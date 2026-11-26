//! CLI catalog and PATH detection.

#[cfg(not(windows))]
use std::path::Path;

use serde::Serialize;

use crate::catalog::{Capabilities, CliSpec};
use crate::spawn::resolve_command;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchInfo {
    pub command: String,
    pub args: Vec<String>,
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub id: String,
    pub label: String,
    pub command: String,
    pub path: String,
    pub launch: LaunchInfo,
    pub capabilities: Capabilities,
    pub custom: bool,
}

/// Built-in shell PTY — always available; platform-specific binary.
#[cfg(windows)]
fn terminal_tool() -> ToolInfo {
    let path = windows_cmd_path();
    ToolInfo {
        id: "terminal".into(),
        label: "Terminal".into(),
        command: "cmd".into(),
        path,
        launch: LaunchInfo {
            command: "cmd".into(),
            args: Vec::new(),
            resolved: true,
        },
        capabilities: Capabilities::default(),
        custom: false,
    }
}

#[cfg(windows)]
fn windows_cmd_path() -> String {
    std::env::var("COMSPEC").unwrap_or_else(|_| {
        std::env::var("SystemRoot")
            .map(|root| format!(r"{root}\System32\cmd.exe"))
            .unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())
    })
}

#[cfg(not(windows))]
fn terminal_tool() -> ToolInfo {
    let (path, command) = unix_login_shell();
    ToolInfo {
        id: "terminal".into(),
        label: "Terminal".into(),
        command: command.clone(),
        path: path.clone(),
        launch: LaunchInfo {
            command,
            args: Vec::new(),
            resolved: true,
        },
        capabilities: Capabilities::default(),
        custom: false,
    }
}

/// Prefer `$SHELL`, then `/bin/zsh`, then `/bin/bash`.
#[cfg(not(windows))]
fn unix_login_shell() -> (String, String) {
    if let Ok(shell) = std::env::var("SHELL") {
        let trimmed = shell.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            let name = Path::new(trimmed)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("sh")
                .to_string();
            return (trimmed.to_string(), name);
        }
    }
    if Path::new("/bin/zsh").is_file() {
        return ("/bin/zsh".into(), "zsh".into());
    }
    ("/bin/bash".into(), "bash".into())
}

pub fn detect_tools(specs: &[CliSpec]) -> Vec<ToolInfo> {
    let mut tools = Vec::new();
    for spec in specs {
        if spec.disabled || spec.id == "terminal" {
            continue;
        }
        let capabilities = spec
            .capabilities
            .resolved(&spec.resume, &spec.sessions, &spec.artifacts);
        let candidate = spec.bin.commands().into_iter().find_map(|command| {
            resolve_command(&command).map(|path| (command, path))
        });
        match candidate {
            Some((command, path)) => tools.push(ToolInfo {
                id: spec.id.clone(),
                label: spec.label.clone(),
                command: command.clone(),
                path: path.clone(),
                launch: LaunchInfo {
                    command,
                    args: spec.bin.args.clone(),
                    resolved: true,
                },
                capabilities,
                custom: spec.custom,
            }),
            None if spec.always_show || spec.custom => {
                let Some(command) = spec.bin.commands().into_iter().next() else {
                    continue;
                };
                tools.push(ToolInfo {
                    id: spec.id.clone(),
                    label: spec.label.clone(),
                    command: command.clone(),
                    path: String::new(),
                    launch: LaunchInfo {
                        command,
                        args: spec.bin.args.clone(),
                        resolved: false,
                    },
                    capabilities,
                    custom: spec.custom,
                });
            }
            None => {}
        }
    }
    tools.push(terminal_tool());
    tools
}

pub fn tool_for_id<'a>(tools: &'a [ToolInfo], cli_id: &str) -> Option<&'a ToolInfo> {
    tools.iter().find(|t| t.id == cli_id)
}

pub fn sort_tools_by_usage(
    tools: &[ToolInfo],
    counts: &std::collections::HashMap<String, u64>,
) -> Vec<ToolInfo> {
    let mut indexed: Vec<(usize, &ToolInfo)> = tools.iter().enumerate().collect();
    indexed.sort_by(|(ia, a), (ib, b)| {
        let ca = counts.get(&a.id).copied().unwrap_or(0);
        let cb = counts.get(&b.id).copied().unwrap_or(0);
        cb.cmp(&ca).then_with(|| ia.cmp(ib))
    });
    indexed.into_iter().map(|(_, t)| t.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_includes_terminal() {
        let tools = detect_tools(&[]);
        let terminal = tools.iter().find(|t| t.id == "terminal").expect("terminal");
        assert!(!terminal.path.is_empty());
        assert!(!terminal.command.is_empty());
        #[cfg(windows)]
        {
            assert_eq!(terminal.command, "cmd");
            assert!(
                terminal.path.to_ascii_lowercase().ends_with("cmd.exe"),
                "expected cmd.exe, got {}",
                terminal.path
            );
        }
        #[cfg(not(windows))]
        {
            assert!(
                terminal.path.starts_with('/'),
                "expected unix shell path, got {}",
                terminal.path
            );
        }
    }

    #[test]
    fn custom_tool_is_always_listed() {
        let spec = crate::catalog::CustomTool {
            id: "my-agent".into(),
            label: "My Agent".into(),
            command: "definitely-not-installed-sema".into(),
            ..Default::default()
        }
        .to_spec();
        let tools = detect_tools(&[spec]);
        let tool = tools.iter().find(|t| t.id == "my-agent").expect("custom");
        assert!(tool.path.is_empty());
        assert!(!tool.launch.resolved);
        assert!(tool.custom);
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_login_shell_fallback_order() {
        let (path, command) = unix_login_shell();
        assert!(Path::new(&path).is_file(), "shell path must exist: {path}");
        assert!(!command.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_path_non_empty() {
        let path = windows_cmd_path();
        assert!(!path.is_empty());
        assert!(path.to_ascii_lowercase().contains("cmd"));
    }
}
