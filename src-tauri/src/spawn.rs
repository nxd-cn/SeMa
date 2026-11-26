//! PATH resolve and spawn target selection (port of spawn-helpers.js).

use std::process::Command;

use crate::cli_detect::ToolInfo;

/// Win32 `CREATE_NO_WINDOW` — hide console flashes for GUI-spawned `where` / `cmd`.
/// Matches Electron `windowsHide: true`. Do not apply on macOS/Unix.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct SpawnTarget {
    pub file: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Auto,
    Cmd,
    Powershell,
    Zsh,
    Bash,
    Sh,
}

impl ShellKind {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "cmd" | "cmd.exe" => Self::Cmd,
            "powershell" | "pwsh" => Self::Powershell,
            "zsh" => Self::Zsh,
            "bash" => Self::Bash,
            "sh" => Self::Sh,
            _ => Self::Auto,
        }
    }
}

pub fn pick_win_executable(lines: &[String]) -> Option<String> {
    let list: Vec<String> = lines
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    list.iter()
        .find(|p| {
            let lower = p.to_ascii_lowercase();
            lower.ends_with(".cmd") || lower.ends_with(".exe") || lower.ends_with(".bat")
        })
        .cloned()
        .or_else(|| list.first().cloned())
}

#[cfg_attr(windows, allow(dead_code))]
pub fn pick_unix_executable(lines: &[String]) -> Option<String> {
    lines
        .iter()
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

pub fn resolve_command(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // GUI subsystem + console `where.exe` without this flag → black console flash.
        let output = Command::new("where")
            .arg(name)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        return pick_win_executable(&lines);
    }
    #[cfg(not(windows))]
    {
        let output = Command::new("which").arg(name).output().ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        pick_unix_executable(&lines)
    }
}

/// Build file + args for portable-pty CommandBuilder.
pub fn spawn_target(tool_path: &str, tool_command: &str, extra_args: &[String]) -> SpawnTarget {
    let extra: Vec<String> = extra_args
        .iter()
        .cloned()
        .filter(|s| !s.is_empty())
        .collect();
    #[cfg(windows)]
    {
        let lower = tool_path.to_ascii_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat")) {
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            let mut parts = vec![tool_command.to_string()];
            parts.extend(extra);
            let cmdline = parts.join(" ");
            return SpawnTarget {
                file: comspec,
                args: vec!["/d".into(), "/s".into(), "/c".into(), cmdline],
            };
        }
        return SpawnTarget {
            file: tool_path.to_string(),
            args: extra,
        };
    }
    #[cfg(not(windows))]
    {
        let _ = tool_command;
        SpawnTarget {
            file: tool_path.to_string(),
            args: extra,
        }
    }
}

/// Build the launch target. Terminal keeps the direct shell path; AI CLIs go
/// through the shell in command mode (no echo).
pub fn build_tool_target(tool: &ToolInfo, shell: ShellKind, extra_args: &[String]) -> SpawnTarget {
    if tool.id == "terminal" {
        return spawn_target(&tool.path, &tool.command, &[]);
    }

    let mut args = tool.launch.args.clone();
    args.extend(extra_args.iter().cloned().filter(|s| !s.is_empty()));

    // Shell-first: hand the configured command name to the terminal. Do NOT use
    // the resolved `where`/`which` path here — the shell must resolve aliases,
    // functions, shims and PATH exactly like the user would type it.
    build_hidden_shell(&tool.launch.command, &args, shell)
}

/// Run the command through the shell's command mode (`-c` / `/c`). Unlike typing
/// it into an interactive prompt, this does not echo the command line at all.
fn build_hidden_shell(command: &str, args: &[String], shell: ShellKind) -> SpawnTarget {
    #[cfg(windows)]
    {
        build_windows_hidden_shell(command, args, shell)
    }
    #[cfg(not(windows))]
    {
        build_unix_hidden_shell(command, args, shell)
    }
}

#[cfg(windows)]
fn build_windows_hidden_shell(
    command: &str,
    args: &[String],
    shell: ShellKind,
) -> SpawnTarget {
    let mut tokens = vec![command.to_string()];
    match shell {
        ShellKind::Powershell => {
            tokens.extend(args.iter().map(|arg| quote_powershell(arg)));
            SpawnTarget {
                file: "powershell.exe".into(),
                args: vec!["-NoLogo".into(), "-Command".into(), tokens.join(" ")],
            }
        }
        _ => {
            // cmd has no backslash-escaped quotes; keep args raw like the legacy
            // direct path. Session ids / flags never contain spaces.
            tokens.extend(args.iter().cloned());
            let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
            SpawnTarget {
                file: comspec,
                args: vec!["/d".into(), "/s".into(), "/c".into(), tokens.join(" ")],
            }
        }
    }
}

#[cfg(not(windows))]
fn build_unix_hidden_shell(command: &str, args: &[String], shell: ShellKind) -> SpawnTarget {
    // Leave custom commands unquoted so shell aliases / functions / words like
    // `go run ./cmd/agent` expand exactly as typed.
    let mut line = command.to_string();
    for arg in args {
        line.push(' ');
        line.push_str(&quote_posix(arg));
    }
    let file = resolve_unix_shell(shell);
    let flag = if file.ends_with("/sh") { "-ic" } else { "-ilc" };
    SpawnTarget {
        file,
        args: vec![flag.into(), line],
    }
}

#[cfg(not(windows))]
fn resolve_unix_shell(shell: ShellKind) -> String {
    let candidate = match shell {
        ShellKind::Zsh => "/bin/zsh",
        ShellKind::Bash => "/bin/bash",
        ShellKind::Sh => "/bin/sh",
        _ => {
            let env_shell = std::env::var("SHELL").unwrap_or_default();
            if !env_shell.trim().is_empty() {
                return env_shell;
            }
            if std::path::Path::new("/bin/zsh").is_file() {
                "/bin/zsh"
            } else {
                "/bin/bash"
            }
        }
    };
    if std::path::Path::new(candidate).is_file() {
        candidate.to_string()
    } else {
        "/bin/sh".into()
    }
}

/// POSIX single-quote: `'` → `'\''`.
#[cfg_attr(windows, allow(dead_code))]
pub fn quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// PowerShell single-quoted string: `'` → `''`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn quote_powershell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_prefers_cmd() {
        let lines = vec![r"C:\npm\claude".into(), r"C:\npm\claude.cmd".into()];
        assert_eq!(
            pick_win_executable(&lines).as_deref(),
            Some(r"C:\npm\claude.cmd")
        );
    }

    #[test]
    fn unix_first_line() {
        let lines = vec!["/opt/homebrew/bin/claude".into()];
        assert_eq!(
            pick_unix_executable(&lines).as_deref(),
            Some("/opt/homebrew/bin/claude")
        );
    }

    #[test]
    fn posix_quote_escapes_single_quotes() {
        assert_eq!(quote_posix("a'b"), "'a'\\''b'");
        assert_eq!(quote_posix("plain"), "'plain'");
    }

    #[test]
    fn powershell_quote_escapes_single_quotes() {
        assert_eq!(quote_powershell("a'b"), "'a''b'");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_shell_sends_command_without_echo() {
        let target = build_unix_hidden_shell(
            "claude",
            &["--continue".to_string()],
            ShellKind::Zsh,
        );
        assert!(target.file.ends_with("zsh") || target.file.ends_with("sh"));
        assert!(matches!(target.args[0].as_str(), "-ilc" | "-ic"));
        let line = &target.args[1];
        assert!(line.starts_with("claude "));
        assert!(line.contains("--continue"));
        assert!(!line.contains("exec"));
        assert!(!line.contains("/opt/homebrew/bin/claude"));
    }

    #[cfg(windows)]
    #[test]
    fn shell_mode_sends_command_not_resolved_path() {
        let tool = crate::cli_detect::ToolInfo {
            id: "opencode".into(),
            label: "OpenCode".into(),
            command: "opencode".into(),
            path: r"C:\Users\demo\AppData\Roaming\npm\opencode.cmd".into(),
            launch: crate::cli_detect::LaunchInfo {
                command: "opencode".into(),
                args: Vec::new(),
            },
            capabilities: Default::default(),
            custom: false,
        };
        let target = build_tool_target(&tool, ShellKind::Cmd, &[]);
        assert!(target.args[3].starts_with("opencode"));
        assert!(!target.args[3].contains("opencode.cmd"));
    }

    #[cfg(not(windows))]
    #[test]
    fn shell_mode_sends_command_not_resolved_path() {
        let tool = crate::cli_detect::ToolInfo {
            id: "opencode".into(),
            label: "OpenCode".into(),
            command: "opencode".into(),
            path: "/opt/homebrew/bin/opencode".into(),
            launch: crate::cli_detect::LaunchInfo {
                command: "opencode".into(),
                args: Vec::new(),
            },
            capabilities: Default::default(),
            custom: false,
        };
        let target = build_tool_target(&tool, ShellKind::Zsh, &[]);
        assert!(!target.args[1].contains("/opt/homebrew/bin/opencode"));
        assert!(target.args[1].starts_with("opencode"));
    }

    #[cfg(windows)]
    #[test]
    fn resolve_where_self_with_no_window_flag() {
        // Smoke: CREATE_NO_WINDOW must not break PATH resolve (where.exe → itself).
        let path = resolve_command("where").expect("where.exe should resolve on Windows");
        let lower = path.to_ascii_lowercase();
        assert!(
            lower.ends_with("where.exe") || lower.ends_with("\\where"),
            "unexpected where path: {path}"
        );
    }
}
